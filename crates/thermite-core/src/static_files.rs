#[cfg(feature = "static-files")]
mod directory;
mod file;
mod found_file;
#[cfg(feature = "static-files")]
mod lookup;
mod media_type;
mod range;

#[cfg(feature = "static-files")]
pub use directory::StaticFiles;
#[cfg(feature = "static-files")]
pub(crate) use directory::respond;
pub use file::{FileError, FileResponse};
#[cfg(feature = "static-files")]
pub(crate) use lookup::{is_file_name, relative_path};
