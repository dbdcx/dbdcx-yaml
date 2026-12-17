//! The arguments of the table functions: constants that are known when the query is planned. A host may pass a boolean
//! or a number as text, e.g. `'true'` or `'100'`.

use dbdcx::Error;
use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::types::{Int16Type, Int32Type, Int64Type};
use dbdcx::arrow_array::{Array, ArrayRef};
use dbdcx::arrow_schema::DataType;
use dbdcx::functions::{Metadata, read_batch};
use dbdcx::schemas::functions::ArgumentSource;

/// The arguments of a call by the names of the parameters of its function.
pub struct Arguments<'a> {
    metadata: &'a Metadata,
    parameters: &'static [&'static str],
}

impl<'a> Arguments<'a> {
    pub fn new(metadata: &'a Metadata, function: &str, parameters: &'static [&'static str]) -> Result<Self, Error> {
        let count = metadata.root().arguments().map_or(0, |arguments| arguments.len());
        if count > parameters.len() {
            return Err(Error::new(format!(
                "{function} has the arguments {}",
                parameters.join(", ")
            )));
        }
        Ok(Self { metadata, parameters })
    }

    fn position(&self, name: &str) -> usize {
        self.parameters
            .iter()
            .position(|parameter| *parameter == name)
            .expect("a parameter of the function")
    }

    /// The value of an argument; None if it is NULL or left out.
    fn constant(&self, name: &str) -> Result<Option<ArrayRef>, Error> {
        let position = self.position(name);
        let arguments = self.metadata.root().arguments().unwrap_or_default();
        if position >= arguments.len() {
            return Ok(None);
        }
        let invalid = |problem: &str| Error::new(format!("{name} {problem}"));
        let argument = arguments
            .get(position)
            .data_as_scalar_argument()
            .ok_or_else(|| invalid("is not a scalar"))?;
        if argument.source() != ArgumentSource::Metadata || !argument.value_available() {
            return Err(invalid("must be known when the query is planned"));
        }
        let values = self
            .metadata
            .root()
            .scalar_arguments()
            .ok_or_else(|| invalid("has no value"))?;
        let values = read_batch(values.bytes())?;
        let column = values
            .columns()
            .get(argument.field() as usize)
            .ok_or_else(|| invalid("has no value"))?;
        Ok((!column.is_empty() && !column.is_null(0)).then(|| column.clone()))
    }

    pub fn string(&self, name: &str) -> Result<Option<String>, Error> {
        let Some(column) = self.constant(name)? else {
            return Ok(None);
        };
        Ok(Some(match column.data_type() {
            DataType::Utf8 => column.as_string::<i32>().value(0).to_owned(),
            DataType::LargeUtf8 => column.as_string::<i64>().value(0).to_owned(),
            DataType::Utf8View => column.as_string_view().value(0).to_owned(),
            DataType::Boolean => column.as_boolean().value(0).to_string(),
            _ => return Err(Error::new(format!("{name} must be a string"))),
        }))
    }

    pub fn bool(&self, name: &str) -> Result<Option<bool>, Error> {
        let Some(column) = self.constant(name)? else {
            return Ok(None);
        };
        if let DataType::Boolean = column.data_type() {
            return Ok(Some(column.as_boolean().value(0)));
        }
        match self.string(name)?.map(|text| text.trim().to_lowercase()).as_deref() {
            Some("") => Ok(None),
            Some("true" | "t" | "1") => Ok(Some(true)),
            Some("false" | "f" | "0") => Ok(Some(false)),
            _ => Err(Error::new(format!("{name} must be true or false"))),
        }
    }

    pub fn integer(&self, name: &str) -> Result<Option<i64>, Error> {
        let Some(column) = self.constant(name)? else {
            return Ok(None);
        };
        let value = match column.data_type() {
            DataType::Int16 => Some(column.as_primitive::<Int16Type>().value(0).into()),
            DataType::Int32 => Some(column.as_primitive::<Int32Type>().value(0).into()),
            DataType::Int64 => Some(column.as_primitive::<Int64Type>().value(0)),
            DataType::Utf8 => match column.as_string::<i32>().value(0).trim() {
                "" => return Ok(None),
                text => text.parse().ok(),
            },
            _ => None,
        };
        value
            .map(Some)
            .ok_or_else(|| Error::new(format!("{name} must be an integer")))
    }
}
