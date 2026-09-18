//! tequila-loader: PE32+ image mapping (Phase 3 / TQ4).
//!
//! Turns a parsed [`tequila_pe::PeImage`] into a live [`MappedImage`] in
//! host address space: reserves `SizeOfImage`, copies in the header and
//! each section, applies section protections, and reports whether the
//! image landed at its preferred base. Base relocations, stack setup, and
//! entry-point transfer are later milestones (TQ5-TQ7); this crate stops
//! at "the bytes are in place with the right permissions."

mod error;
mod image;

pub use error::LoaderError;
pub use image::{map_image, MappedImage, MappedSection};

#[cfg(test)]
mod tests;
