//! Reads Wallpaper Engine scenes: packages (`.pkg`), textures (`.tex`), and
//! the JSON that describes a scene, for Wallpaper Fetcher's own renderer.
//!
//! Formats were worked out from the files themselves and checked against
//! every scene installed while writing this; nothing here comes from
//! Wallpaper Engine's code.

pub mod assets;
pub mod bc;
mod error;
pub mod json;
pub mod mdl;
pub mod particles;
pub mod pkg;
pub mod project;
mod reader;
pub mod scene;
pub mod shader;
pub mod survey;
pub mod tex;

pub use error::{Error, Result};
