# yaml

A [dbdcx](https://github.com/dbdcx/dbdc-extension-sdk) extension that reads YAML files into tables and queries YAML
texts. It is a port of [duckdb_yaml](https://github.com/teaguesterling/duckdb_yaml), the yaml community extension of
DuckDB by Teague Sterling, under the MIT License. The functions keep the names and the order of the arguments of DuckDB,
so queries carry over; what differs is below.

Upstream is C++ on yaml-cpp. This port is Rust on [yaml-rust2](https://github.com/Ethiraric/yaml-rust2), a maintained
parser of YAML 1.2 in pure Rust, which compiles to `wasm32-wasip1` without C. Its parser gives events with the style of
every scalar, so a quoted `"123"` stays a string while a plain `123` is a number, and maps keep the order and the
repetitions of their keys, which yaml_to_json needs. serde_yaml_ng resolves types itself and loses the quotes; saphyr,
the successor of yaml-rust2, still changes its API.

| Function | |
| --- | --- |
| `read_yaml(source, ...)` | The rows of YAML files, with a column for each key |
| `read_yaml_objects(source, ...)` | Each document of YAML files as one value |
| `read_yaml_frontmatter(source, ...)` | The YAML frontmatter of Markdown and other text files |
| `parse_yaml(yaml_string, ...)` | The rows of a YAML text |
| `yaml_each(yaml)`, `yaml_array_elements(yaml)` | The entries of a map, or the items of a sequence, as rows |
| Scalar functions | `yaml_valid`, `yaml_type`, `yaml_extract`, `yaml_extract_string`, `yaml_value`, `yaml_exists`, `yaml_keys`, `yaml_array_length`, `yaml_structure`, `yaml_contains`, `yaml_merge_patch`, `yaml_to_json`, `json_to_yaml`, `format_yaml`, `yaml` |

The files are external sources (runtime contract of the SDK): the host finds and reads them, with its own credentials.
The extension sends no HTTP requests and never sees the credentials.

## Arguments

Arguments are positional, in the order of the tables below, as the manifest declares them. Hosts with named arguments
take the names of DuckDB, e.g. `read_yaml(source, ignore_errors => true)`. An argument that is left out or NULL has the
default; `records` and `list_column_name` must not be empty. Arguments have the types of the tables, as the host binds
them: a bool is `true` or `false` and a bigint a number, e.g. `read_yaml(source, false)` or `sample_size => 100`; text
such as `'true'` or `'100'` is an error.

### read_yaml

| Argument | Type | Default | |
| --- | --- | --- | --- |
| `source` | external source | | One or more files. How to write it depends on the database, e.g. `s3_location(...)` |
| `auto_detect` | bool | true | Infer the types of the columns; false makes them Varchar |
| `columns` | varchar | | Types of columns, as a YAML or JSON map, e.g. `{id: BIGINT, tags: "VARCHAR[]"}`. The others are inferred |
| `records` | varchar | | A dotted path to a sequence of maps, e.g. `data.items`, whose maps are the rows |
| `multi_document` | varchar | `rows` | `rows`: every document is a row. `first`: only the first one. `frontmatter`: the first document is metadata of the others. `list`: the documents of a file are one row |
| `expand_root_sequence` | bool | true | The items of a sequence at the root are rows |
| `ignore_errors` | bool | false | Skip files that cannot be read, keep the documents that parse alone, and read values that do not fit their column as NULL |
| `compression` | varchar | `auto` | `auto` (by the extension of the path, `.gz` or `.zst`), `gzip`, `zstd` or `none` |
| `maximum_object_size` | bigint | 16 MiB | The most bytes of a file, after decompression |
| `strip_document_suffixes` | bool | true | Remove words after the tag and the anchor of `---` lines, e.g. `stripped` of Unity |
| `frontmatter_as_columns` | bool | true | In the frontmatter mode, a column `meta_<key>` for each key of the first document; false makes it one column `frontmatter` |
| `list_column_name` | varchar | `documents` | In the list mode, the name of the column |
| `sample_size` | bigint | 20480 | The rows of the sample that decides the columns; -1 for all |
| `maximum_sample_files` | bigint | 32 | The files of the sample; -1 for all |

Planning reads files until the sample is full, for the names and the types of the columns. In the rows mode, without
`records` or `ignore_errors`, it parses a file only as far as the sample needs. Execution reads every file, each in a
worker, so rows of different files have no order. Columns are the keys in the order that they first appear; a key that
is repeated in a map has its first value. A document that is null, e.g. one with only a comment, is a row of NULLs.

If some rows are not maps, e.g. scalars, the rows are one column `value`. A value after the sample that does not fit its
column, e.g. text in a column of numbers, is an error that names it, or NULL with `ignore_errors`. When the sample did
not see every row, integer columns are BigInt, as in read_json.

### read_yaml_objects

`read_yaml_objects(source, auto_detect, ignore_errors, compression, maximum_object_size, multi_document, sample_size,
maximum_sample_files, strip_document_suffixes)`, as for read_yaml. Every document is a row with one column `yaml`; a
sequence at the root is one value.

### read_yaml_frontmatter

`read_yaml_frontmatter(source, as_yaml_objects, content, filename)`, the booleans false by default:

| Argument | |
| --- | --- |
| `as_yaml_objects` | The frontmatter as one column `frontmatter`, its text as it is, instead of a column for each key |
| `content` | A column `content` with the text after the frontmatter |
| `filename` | A column `filename` with the path of the file, first |

Frontmatter begins with a line `---` at the start of a file, after a byte order mark, and ends with a line `---` or
`...`. Files without frontmatter, or with an empty one, have no row. A value that does not fit its column is NULL, and a
file that cannot be read or parsed is skipped, as in upstream; the log has why. A file has at most 16 MiB.

### parse_yaml, yaml_each and yaml_array_elements

`parse_yaml(yaml_string, multi_document, expand_root_sequence)` reads a text as read_yaml reads a file, with every
document in the sample. Rows that are not all maps are one column `yaml`. `frontmatter` and `list` are read as `rows`,
as in upstream.

`yaml_each(yaml)` has the columns `key` and `value`, `yaml_array_elements(yaml)` the column `value`, the values as YAML
in the flow style. Their argument is a constant, as in upstream; NULL has no rows.

### Scalar functions

YAML arguments are texts, and so are `path`, `style` and `multiline`; `indent` is a bigint. The functions read the first
document, yaml_to_json all of them. A NULL argument gives NULL.

| Function | Result | |
| --- | --- | --- |
| `yaml(yaml_str)` | varchar | The text, which must be valid YAML; an error otherwise |
| `yaml_valid(yaml)` | bool | Whether the text is YAML with at least one document; `''` is not |
| `yaml_type(yaml, path)` | varchar | `object`, `array`, `scalar` or `null`; NULL if the path does not exist |
| `yaml_extract(yaml, path)` | varchar | The value as YAML in the flow style, e.g. `{name: John, age: 30}`; `~` for a null. Also `yaml_extract_path` |
| `yaml_extract_string(yaml, path)` | varchar | A scalar as it is written, a collection as YAML; NULL for a null. Also `yaml_extract_path_text` |
| `yaml_value(yaml, path)` | varchar | A scalar as it is written; NULL for a collection or a null |
| `yaml_exists(yaml, path)` | bool | Whether the path exists; false for invalid YAML or an invalid path |
| `yaml_keys(yaml, path)` | array of varchar | The keys of a map; NULL for anything else |
| `yaml_array_length(yaml, path)` | bigint | The items of a sequence; NULL for anything else |
| `yaml_structure(yaml)` | json | The types of the values, e.g. `{"a":"UBIGINT","b":["VARCHAR"]}` |
| `yaml_contains(yaml, needle)` | bool | Whether a map has the entries of the needle, a sequence its items, a scalar is equal |
| `yaml_merge_patch(target, patch)` | varchar | The target with the patch merged in, as JSON Merge Patch (RFC 7386) merges |
| `yaml_to_json(yaml)` | json | The documents as JSON: one as it is, several as an array, none as `null` |
| `json_to_yaml(json)` | varchar | JSON as YAML in the flow style, what `value_to_yaml` of upstream returns for a JSON value |
| `format_yaml(yaml, style, multiline, indent)` | varchar | The YAML in the style `flow` (the default) or `block`, with multi-line strings `auto`, `literal` or `quoted`, indented by a bigint from 1 to 10, 2 by default, e.g. `format_yaml(yaml, 'block', NULL, 4)` |

The `path` of yaml_type, yaml_keys and yaml_array_length can be left out; NULL is the document too. A path starts with
`$`, has keys after dots and indexes in brackets, e.g. `$.person.tags[0]`; quotes or a backslash keep a dot in a key,
e.g. `$."a.b"`. With an empty text, yaml_type is `null`, yaml_extract `null`, yaml_to_json `null`, yaml_exists false and
the others NULL.

Strings that would read back as something else, such as `"123"`, `"true"`, `"2024-01-15"` or `"yes"`, which YAML 1.1
reads as a boolean, are double-quoted in all YAML that the functions write.

## Types

Plain scalars have the types of the YAML 1.2 core schema: `true`, `True` and `TRUE` are booleans, `yes` and `on` are
text; `42`, `0x1F` and `0o17` are integers, `1.5`, `1e3` and `.inf` doubles; `~`, `null` and nothing are NULL. Quoted
scalars are text. Dates, times and timestamps are detected in both, as in read_json. The types of the contract:

| Value | Column |
| --- | --- |
| Booleans | Bool |
| Integers | SmallInt, Integer or BigInt, the smallest that fits; upstream's TINYINT is SmallInt |
| Floats, and integers with floats | Double |
| `2024-01-15` | Date |
| `14:30:00`, with seconds | Time |
| `2024-01-15T14:30:00`, with seconds | Timestamp |
| `2024-01-15T14:30:00Z`, or with an offset | TimestampTZ, in UTC |
| Text, UUIDs | Varchar |
| Maps, and sequences with maps | JSON, as yaml_to_json writes them |
| Sequences of scalars | Array of the type of their items, Varchar[] if they differ |
| Values of different types in different rows | YAML: Varchar with each value as YAML in the flow style, so `"2"` keeps its quotes |

Integers widen, integers and doubles are Double. A column without values is Varchar. In a JSON column, a scalar is
written as yaml_to_json writes it. In a Varchar column, a map or a sequence is YAML in the flow style. `columns` takes
`VARCHAR`, `JSON`, `YAML`, `BOOLEAN`, `SMALLINT`, `INTEGER`, `BIGINT`, `DOUBLE`, `DATE`, `TIME`, `TIMESTAMP`,
`TIMESTAMPTZ` and arrays of them, e.g. `INTEGER[]`. A Bool column also reads `yes`, `no`, `on`, `off`, `y` and `n`.

## Differences from upstream

Left out, because the contract or the manifest cannot express them:

- **yaml_agg**: an aggregate. Extensions have scalar and table functions.
- **COPY TO ... (FORMAT yaml)**: extensions have no copy functions.
- **value_to_yaml and to_yaml of any type**: a parameter has one declared type. json_to_yaml takes JSON, to which a host
  can cast other values.
- **from_yaml(yaml, structure)**: its result type is that of its second argument, and the contract has no structs.
- **yaml_build_object(key, value, ...)**: a variable number of arguments of any type.
- **yaml_set_default_style, yaml_get_default_style** and the setters and getters of the limits, `yaml_set_max_*`:
  settings for the whole database; instances of an extension share no state. format_yaml takes the style as an argument.
- **The YAML type**, its casts, the operator `->>` and `FROM 'file.yaml'`: types, operators and replacement scans belong
  to the host. YAML is Varchar.
- **Structs and maps**: a map of YAML is JSON instead of a STRUCT, so `person.name` is a JSON path in the host, e.g.
  `person->>'name'`. `columns` has no `STRUCT(...)` or `MAP(...)`, and takes a YAML map instead of a struct.
- **Paths, globs and lists of files**: the source is an external source, which the host makes of them.
- **Dates in other forms**, such as `13-01-2026`, with a format detected for each column: they stay text.
- `maximum_file_size`, the alias of `maximum_object_size`, and `columns` of read_yaml_objects.

Behaves differently:

- multi_document is a varchar, where upstream also takes a bool: upstream's `true` is `'rows'` here, `false` is
  `'first'`. The texts `'true'` and `'false'` are errors.

- An optional argument that is NULL is left out: `yaml_type(yaml, NULL)` is the type of the document, where upstream
  returns NULL.
- format_yaml takes YAML text and writes it in another style, where upstream writes any value, so a text is a string
  there: `format_yaml('a: 1')` is `{a: 1}` here and `"a: 1"` there.
- yaml-rust2 rejects tags with an undeclared handle, e.g. `--- !u!1` without `%TAG !u! ...`, which yaml-cpp accepts.
  A `%TAG` directive applies to the documents after it too, as Unity writes them. The messages of syntax errors differ.
- Aliases may add at most 1,000,000 nodes to a text, where upstream counts 50,000,000 visits of nodes. Collections nest
  at most 1000 deep in both. All scalar functions take texts of at most 16 MiB; upstream checks only some of them.
- In the frontmatter mode, the `meta_` columns are the keys of the first documents of all sampled files, not only of the
  first one. Arrays whose items have different types in different rows merge them, where upstream keeps the first.
- yaml_structure lists the keys of the maps of a sequence in the order that they first appear.
- json_to_yaml quotes strings that would read back as something else; value_to_yaml of a JSON value writes them plain.
- A Double column fails for an integer past 2^53 that it cannot hold exactly, or reads it as NULL with
  `ignore_errors`, where upstream gives the column another type.

## Limits

- A file and its tree stay in memory while a worker converts it. The module declares 512 MiB, but hosts can give less,
  by default 64 MiB. Before it parses a file, the extension checks that 6 times its size and 16 MiB more would fit, and
  fails with "the file is too large for the memory of the extension" otherwise. With 64 MiB, files of a few MiB work.
- A file is read as a whole, also with random access, and decompressed in memory.
- The 16 MiB of `maximum_object_size` and of the frontmatter apply after decompression.

## Log

Events for the log of the host, for those who run it. The host adds the call and the time.

| Topic | Level | JSON |
| --- | --- | --- |
| `planned` | info | `files`, `sampled_files`, `columns`, `rows`: what planning of read_yaml found |
| `file-read` | trace | `file`, `rows` |
| `file-skipped` | warning | `file`, `error`: a file that `ignore_errors` or read_yaml_frontmatter skipped |

## Build and test

`bazel build -c opt //:yaml` builds `bazel-bin/yaml.wasm`. `bazel test //...` runs it on the native and the browser test
host of the SDK, with rustfmt and clippy. `bazel run @dbdcx//bazel:rustfmt` formats the code.

- `unit_test` tests the parser, the core schema, the emitter, JSON, paths, the types of columns and the frontmatter.
- `read_test` runs read_yaml, read_yaml_objects and read_yaml_frontmatter on `dbdcx-driver`, with files in memory:
  those of the tests of upstream (`tests/files.rs`), and compressed ones that the test writes.
- `functions_test` runs the scalar functions, parse_yaml, yaml_each and yaml_array_elements on `dbdcx-driver`.
- `browser_test_chromium`, `browser_test_firefox` and `browser_test_webkit` pass the same files from a local server as
  external sources, and run scalar functions on rows. WebKit needs libraries of the system, see
  `install-webkit-libraries` in the SDK.
- `hyper_test_chromium` runs SQL on the extension in Hyper ([tests/hyper](../tests/hyper)), with the hyperdb-wasm
  of the SDK.

Both test hosts bind the arguments of a call to the parameters of `dbdcx.yaml`, as a database does: a value converts to
the type of its parameter as SQL converts it, and text where a bool or a bigint is declared is an error.

The expected results are those of the tests of upstream, `test/sql`, with JSON for structs and SmallInt for TINYINT.

### How this repository uses the SDK

The SDK is the Bazel module `dbdcx`, pinned to a commit in `MODULE.bazel` and in `.github/workflows/build.yml` and
`release.yml`. Bazel reads some things only from the root module, so this repository repeats them and has to update them
with the pin:

- the Rust toolchain (`MODULE.bazel`)
- `.bazelversion`, and the flags of `.bazelrc`, e.g. for the isolated crates of the SDK

To change the SDK and the extension together, point Bazel to a local checkout in `.bazelrc.user`, which git ignores:

```
common --override_module=dbdcx=/absolute/path/to/dbdc-extension-sdk
```

Afterwards push the SDK, update the commit in the three files and test without the override.

## License

The functions, their behavior and the files of the tests come from duckdb_yaml, MIT License, Copyright (c) 2024-2026
Teague Sterling, whose license is in [LICENSE-duckdb_yaml](../LICENSE-duckdb_yaml). The files that translate its code or
copy its tests say so at their top.

The logo is [that of YAML](https://commons.wikimedia.org/wiki/File:Official_YAML_Logo.svg), in the public domain.
