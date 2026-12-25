//! The YAML extension of DuckDB (duckdb_yaml by Teague Sterling, MIT License) as a dbdcx extension: table functions
//! that read YAML files of external sources and YAML texts, and scalar functions of YAML texts. docs/yaml.md has the
//! functions, their arguments and how they differ from upstream.

#![forbid(unsafe_code)]

mod arguments;
mod columns;
mod core;
mod emit;
mod frontmatter;
mod json;
mod node;
mod path;
mod read;
mod scalars;
mod source;

use dbdcx::Error;
use dbdcx::arrow_buffer::Buffer;
use dbdcx::functions::{Description, Function, HostContext, Metadata, RunContext, TableWork, Unit, Worker};
use dbdcx::runtime::external_sources::ExternalSource;
use dbdcx::runtime::logging::{self, Level};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use arguments::Arguments;
use columns::{BatchBuilder, Column, Type};
use node::{Node, Stop};
use read::{Converter, Options, Plan, Sample};
use scalars::Evaluator;

/// Adds an event to the log of the host, for those who run it.
fn log(level: Level, topic: &str, json: serde_json::Value) {
    logging::log(level, topic, &json.to_string());
}

/// Names the file in an error.
fn in_file(file: &ExternalSource, error: Error) -> Error {
    match error.0.contains(&file.path) {
        true => error,
        false => Error::new(format!("Error processing YAML file '{}': {error}", file.path)),
    }
}

fn plan_data(plan: &impl Serialize) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(plan).map_err(|e| Error::new(e.to_string()))
}

fn plan<T: DeserializeOwned>(metadata: &Metadata) -> Result<T, Error> {
    let plan = metadata.plan_data().ok_or("the call was not planned")?;
    serde_json::from_slice(plan).map_err(|e| Error::new(e.to_string()))
}

fn describe(columns: &[Column], plan_data: Vec<u8>) -> Result<Description, Error> {
    Ok(Description {
        plan_data: Some(plan_data),
        progress: Unit::Rows,
        ..Description::from_schema(&columns::schema(columns))?
    })
}

/// The function of the files of a call: read_yaml or read_yaml_objects.
fn file_function(metadata: &Metadata) -> read::Function {
    match metadata.name() {
        "read_yaml_objects" => read::Function::ReadYamlObjects,
        _ => read::Function::ReadYaml,
    }
}

/// The morsels of the files of a call: their numbers.
fn file_morsels(metadata: &Metadata) -> Result<Vec<[u8; 4]>, Error> {
    let files = metadata.external_sources(0)?.len() as u32;
    Ok((0..files).map(u32::to_le_bytes).collect())
}

/// The file of a morsel.
fn morsel_file<'a>(files: &'a [ExternalSource], morsel: &Buffer) -> Result<&'a ExternalSource, Error> {
    let index = morsel
        .first_chunk::<4>()
        .map(|bytes| u32::from_le_bytes(*bytes) as usize);
    index
        .and_then(|index| files.get(index))
        .ok_or_else(|| Error::new("a morsel names no file"))
}

/// read_yaml(source, ...) and read_yaml_objects(source, ...): the rows of YAML files. Planning reads a sample of them
/// for the columns; execution reads each file in a worker of its own.
struct ReadFiles;

impl Function for ReadFiles {
    async fn describe_call(metadata: &Metadata, cx: &HostContext) -> Result<Description, Error> {
        let options = Options::new(metadata, file_function(metadata))?;
        let files = metadata.external_sources(0)?;
        if files.is_empty() && !options.ignore_errors {
            return Err(Error::new("No YAML files found matching the input path"));
        }
        let mut sample = Sample::default();
        for file in &files {
            if sample.is_full(&options) {
                sample.truncated = true;
                break;
            }
            let read = async {
                let text = source::read_text(file, options.compression, options.maximum_object_size, cx).await?;
                let documents = read::documents(&text, &options, sample.stop(&options))?;
                sample.add(documents, &options)
            };
            if let Err(error) = read.await {
                if !options.ignore_errors {
                    return Err(in_file(file, error));
                }
                log(
                    Level::Warning,
                    "file-skipped",
                    json!({"file": file.path, "error": error.0}),
                );
            }
        }
        let plan = Plan::new(&sample, &options)?;
        let (columns, rows) = (plan.columns.len(), plan.rows);
        log(
            Level::Info,
            "planned",
            json!({"files": files.len(), "sampled_files": sample.files, "columns": columns, "rows": rows}),
        );
        describe(&plan.columns, plan_data(&plan)?)
    }

    async fn run(metadata: &Metadata, scheduler: &mut RunContext) -> Result<(), Error> {
        scheduler.estimate(plan::<Plan>(metadata)?.rows);
        let task = TableWork::new(read_files)
            .constant_state(metadata.bytes())
            .consumes_morsel_list(file_morsels(metadata)?)
            .produces_output();
        scheduler.yield_work(task).await?;
        Ok(())
    }
}

/// A worker of read_yaml or read_yaml_objects: reads the files of its morsels.
async fn read_files(metadata: &Buffer, worker: &mut Worker) -> Result<Vec<u8>, Error> {
    let metadata = Metadata::parse(metadata.to_vec())?;
    let options = Options::new(&metadata, file_function(&metadata))?;
    let plan: Plan = plan(&metadata)?;
    let files = metadata.external_sources(0)?;
    while let Some(morsel) = worker.next_morsel().await? {
        let file = morsel_file(&files, &morsel)?;
        if let Err(error) = read_file(file, &plan, &options, worker).await {
            if !options.ignore_errors {
                return Err(in_file(file, error));
            }
            log(
                Level::Warning,
                "file-skipped",
                json!({"file": file.path, "error": error.0}),
            );
        }
    }
    Ok(Vec::new())
}

async fn read_file(file: &ExternalSource, plan: &Plan, options: &Options, worker: &mut Worker) -> Result<(), Error> {
    let text = source::read_text(file, options.compression, options.maximum_object_size, worker).await?;
    let documents = read::documents(&text, options, Stop::Never)?.documents;
    drop(text);
    let mut converter = Converter::new(plan, options, documents)?;
    let mut rows = 0;
    while let Some(batch) = converter.next_batch()? {
        rows += batch.num_rows();
        worker.progress(batch.num_rows() as u64);
        worker.emit_rows(&batch).await?;
    }
    log(Level::Trace, "file-read", json!({"file": file.path, "rows": rows}));
    Ok(())
}

/// parse_yaml(yaml_string, multi_document, expand_root_sequence): the rows of a YAML text, like those of a file.
struct ParseYaml;

impl ParseYaml {
    fn text(metadata: &Metadata) -> Result<String, Error> {
        let arguments = Arguments::new(metadata, read::PARSE_YAML);
        arguments
            .string("yaml_string")?
            .ok_or_else(|| Error::new("parse_yaml input cannot be NULL"))
    }
}

impl Function for ParseYaml {
    async fn describe_call(metadata: &Metadata, _: &HostContext) -> Result<Description, Error> {
        let options = Options::new(metadata, read::Function::ParseYaml)?;
        let documents = read::documents(&Self::text(metadata)?, &options, Stop::Never)?;
        let mut sample = Sample::default();
        sample.add(documents, &options)?;
        let plan = Plan::new(&sample, &options)?;
        describe(&plan.columns, plan_data(&plan)?)
    }

    async fn run(metadata: &Metadata, scheduler: &mut RunContext) -> Result<(), Error> {
        scheduler.estimate(plan::<Plan>(metadata)?.rows);
        let task = TableWork::new(parse_text)
            .constant_state(metadata.bytes())
            .produces_output();
        scheduler.yield_work(task).await?;
        Ok(())
    }
}

async fn parse_text(metadata: &Buffer, worker: &mut Worker) -> Result<Vec<u8>, Error> {
    let metadata = Metadata::parse(metadata.to_vec())?;
    let options = Options::new(&metadata, read::Function::ParseYaml)?;
    let plan: Plan = plan(&metadata)?;
    let documents = read::documents(&ParseYaml::text(&metadata)?, &options, Stop::Never)?.documents;
    let mut converter = Converter::new(&plan, &options, documents)?;
    while let Some(batch) = converter.next_batch()? {
        worker.progress(batch.num_rows() as u64);
        worker.emit_rows(&batch).await?;
    }
    Ok(Vec::new())
}

/// read_yaml_frontmatter(source, as_yaml_objects, content, filename): the frontmatter of text files, a row for each
/// file that has one. A file that cannot be read or parsed is skipped, as in upstream.
struct ReadYamlFrontmatter;

impl Function for ReadYamlFrontmatter {
    async fn describe_call(metadata: &Metadata, cx: &HostContext) -> Result<Description, Error> {
        let options = frontmatter::Options::new(metadata)?;
        let files = metadata.external_sources(0)?;
        if files.is_empty() {
            return Err(Error::new("No files found matching the provided path"));
        }
        let mut inference = frontmatter::Inference::default();
        if !options.as_yaml_objects {
            for file in &files {
                match source::read_text(file, source::Compression::Auto, node::MAX_INPUT as u64, cx).await {
                    Ok(text) => inference.add(&text),
                    Err(error) => log(
                        Level::Warning,
                        "file-skipped",
                        json!({"file": file.path, "error": error.0}),
                    ),
                }
            }
        }
        let plan = inference.finish(&options);
        describe(&plan.columns, plan_data(&plan)?)
    }

    async fn run(metadata: &Metadata, scheduler: &mut RunContext) -> Result<(), Error> {
        scheduler.estimate(plan::<frontmatter::Plan>(metadata)?.rows);
        let task = TableWork::new(read_frontmatter)
            .constant_state(metadata.bytes())
            .consumes_morsel_list(file_morsels(metadata)?)
            .produces_output();
        scheduler.yield_work(task).await?;
        Ok(())
    }
}

async fn read_frontmatter(metadata: &Buffer, worker: &mut Worker) -> Result<Vec<u8>, Error> {
    let metadata = Metadata::parse(metadata.to_vec())?;
    let options = frontmatter::Options::new(&metadata)?;
    let plan: frontmatter::Plan = plan(&metadata)?;
    let files = metadata.external_sources(0)?;
    let mut batch = BatchBuilder::new(&plan.columns);
    while let Some(morsel) = worker.next_morsel().await? {
        let file = morsel_file(&files, &morsel)?;
        let text = source::read_text(file, source::Compression::Auto, node::MAX_INPUT as u64, worker).await;
        let appended = text.and_then(|text| frontmatter::append(&mut batch, &plan, &options, &file.path, &text));
        if let Err(error) = appended {
            log(
                Level::Warning,
                "file-skipped",
                json!({"file": file.path, "error": error.0}),
            );
        }
        if batch.is_full() {
            emit(&mut batch, worker).await?;
        }
    }
    emit(&mut batch, worker).await?;
    Ok(Vec::new())
}

async fn emit(batch: &mut BatchBuilder, worker: &mut Worker) -> Result<(), Error> {
    if batch.rows() > 0 {
        let output = batch.finish()?;
        worker.progress(output.num_rows() as u64);
        worker.emit_rows(&output).await?;
    }
    Ok(())
}

/// yaml_each(yaml) and yaml_array_elements(yaml): the entries of a map, or the items of a sequence, as rows. The
/// argument is a constant, as in upstream.
struct Unnest;

impl Unnest {
    fn is_each(metadata: &Metadata) -> bool {
        metadata.name() == "yaml_each"
    }

    fn columns(metadata: &Metadata) -> Vec<Column> {
        let column = |name: &str| Column {
            name: name.into(),
            column_type: Type::Varchar,
        };
        match Self::is_each(metadata) {
            true => vec![column("key"), column("value")],
            false => vec![column("value")],
        }
    }

    /// The rows: key and value, or the value. NULL has none.
    fn rows(metadata: &Metadata) -> Result<Vec<Vec<Node>>, Error> {
        let each = Self::is_each(metadata);
        let name = metadata.name().to_owned();
        let arguments = Arguments::new(metadata, &["yaml"]);
        let Some(text) = arguments.string("yaml")? else {
            return Ok(vec![]);
        };
        node::check_size(&text, &name)?;
        let document = node::parse_first(&text).map_err(|e| Error::new(format!("Error parsing YAML: {e}")))?;
        let value = |node: &Node| Node::string(emit::flow(node));
        Ok(match (each, document) {
            (true, Node::Map(entries)) => entries
                .iter()
                .map(|(key, item)| vec![Node::string(key.key()), value(item)])
                .collect(),
            (false, Node::Seq(items)) => items.iter().map(|item| vec![value(item)]).collect(),
            (true, _) => return Err(Error::new("yaml_each requires a YAML object")),
            (false, _) => return Err(Error::new("yaml_array_elements requires a YAML array")),
        })
    }
}

impl Function for Unnest {
    async fn describe_call(metadata: &Metadata, _: &HostContext) -> Result<Description, Error> {
        let rows = Self::rows(metadata)?.len() as u64;
        describe(&Self::columns(metadata), plan_data(&rows)?)
    }

    async fn run(metadata: &Metadata, scheduler: &mut RunContext) -> Result<(), Error> {
        scheduler.estimate(plan::<u64>(metadata)?);
        let task = TableWork::new(unnest)
            .constant_state(metadata.bytes())
            .produces_output();
        scheduler.yield_work(task).await?;
        Ok(())
    }
}

async fn unnest(metadata: &Buffer, worker: &mut Worker) -> Result<Vec<u8>, Error> {
    let metadata = Metadata::parse(metadata.to_vec())?;
    let mut batch = BatchBuilder::new(&Unnest::columns(&metadata));
    for row in Unnest::rows(&metadata)? {
        for (column, value) in batch.columns.iter_mut().zip(&row) {
            column.append(Some(value), true)?;
        }
        batch.end_row();
        if batch.is_full() {
            emit(&mut batch, worker).await?;
        }
    }
    emit(&mut batch, worker).await?;
    Ok(Vec::new())
}

dbdcx::export! {
    table "read_yaml" => ReadFiles,
    table "read_yaml_objects" => ReadFiles,
    table "read_yaml_frontmatter" => ReadYamlFrontmatter,
    table "parse_yaml" => ParseYaml,
    table "yaml_each" => Unnest,
    table "yaml_array_elements" => Unnest,
    scalar "yaml" => Evaluator<scalars::YamlFunction>,
    scalar "yaml_valid" => Evaluator<scalars::YamlValid>,
    scalar "yaml_type" => Evaluator<scalars::YamlType>,
    scalar "yaml_extract" => Evaluator<scalars::YamlExtract>,
    scalar "yaml_extract_path" => Evaluator<scalars::YamlExtract>,
    scalar "yaml_extract_string" => Evaluator<scalars::YamlExtractString>,
    scalar "yaml_extract_path_text" => Evaluator<scalars::YamlExtractString>,
    scalar "yaml_value" => Evaluator<scalars::YamlValue>,
    scalar "yaml_exists" => Evaluator<scalars::YamlExists>,
    scalar "yaml_keys" => Evaluator<scalars::YamlKeys>,
    scalar "yaml_array_length" => Evaluator<scalars::YamlArrayLength>,
    scalar "yaml_structure" => Evaluator<scalars::YamlStructure>,
    scalar "yaml_contains" => Evaluator<scalars::YamlContains>,
    scalar "yaml_merge_patch" => Evaluator<scalars::YamlMergePatch>,
    scalar "yaml_to_json" => Evaluator<scalars::YamlToJson>,
    scalar "json_to_yaml" => Evaluator<scalars::JsonToYaml>,
    scalar "format_yaml" => Evaluator<scalars::FormatYaml>,
}
