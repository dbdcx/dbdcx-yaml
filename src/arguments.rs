//! The arguments of the table functions: constants that are known when the query is planned, in the types of their
//! parameters. An optional parameter that a call leaves out is NULL.

use dbdcx::Error;
use dbdcx::functions::Metadata;

/// The arguments of a call by the names of the parameters of its function.
pub struct Arguments<'a> {
    metadata: &'a Metadata,
    parameters: &'static [&'static str],
}

impl<'a> Arguments<'a> {
    pub fn new(metadata: &'a Metadata, parameters: &'static [&'static str]) -> Self {
        Self { metadata, parameters }
    }

    fn position(&self, name: &str) -> usize {
        self.parameters
            .iter()
            .position(|parameter| *parameter == name)
            .expect("a parameter of the function")
    }

    /// A varchar or json argument; None if it is NULL.
    pub fn string(&self, name: &str) -> Result<Option<String>, Error> {
        self.metadata.optional_string_argument(self.position(name))
    }

    /// A bool argument; None if it is NULL.
    pub fn bool(&self, name: &str) -> Result<Option<bool>, Error> {
        self.metadata.optional_boolean_argument(self.position(name))
    }

    /// A bigint argument; None if it is NULL.
    pub fn integer(&self, name: &str) -> Result<Option<i64>, Error> {
        self.metadata.optional_integer_argument(self.position(name))
    }
}
