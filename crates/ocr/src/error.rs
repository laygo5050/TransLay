use std::fmt;

/// 包一层说明文字。能从 `ort::Error` 和 `std::io::Error` 转过来。
#[derive(Debug)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<ort::Error> for Error {
    fn from(value: ort::Error) -> Self {
        Error(value.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Error(value.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn lift<T, E: fmt::Display>(result: std::result::Result<T, E>) -> Result<T> {
    result.map_err(|e| Error(e.to_string()))
}
