use std::fmt;
use std::io;

/// Anything that can go wrong reading a scene.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The bytes aren't what the format says they should be.
    Format(String),
    Json(serde_json::Error),
    Image(image::ImageError),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn format_error<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Format(message.into()))
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Format(m) => f.write_str(m),
            Error::Json(e) => write!(f, "bad JSON: {e}"),
            Error::Image(e) => write!(f, "bad image: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Json(e) => Some(e),
            Error::Image(e) => Some(e),
            Error::Format(_) => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}

impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        Error::Image(e)
    }
}
