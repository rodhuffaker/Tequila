//! tequila-loader: PE32+ image mapping and base relocation (Phase 3 /
//! TQ4-TQ5).
//!
//! Turns a parsed [`tequila_pe::PeImage`] into a live [`MappedImage`] in
//! host address space: reserves `SizeOfImage`, copies in the header and
//! each section, applies base relocations if the image did not land at its
//! preferred `ImageBase`, and applies each section's final protection.
//! Stack setup and entry-point transfer are later milestones (TQ6-TQ7);
//! this crate stops at "the bytes are in place, correctly addressed, with
//! the right permissions."

mod error;
mod image;
mod relocate;

pub use error::LoaderError;
pub use image::{map_image, MappedImage, MappedSection};

#[cfg(test)]
mod tests;
