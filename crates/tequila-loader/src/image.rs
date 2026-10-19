use tequila_host::{HostMemory, Protection};
use tequila_memory::MappedRegion;
use tequila_observe::{EventBuilder, FlightRecorder};
use tequila_pe::{
    DataDirectoryIndex, ExportedFunction, ImportedModule, Machine, PeImage, ResourceDirectory,
    SectionHeader,
};

use crate::error::LoaderError;
use crate::relocate;

const PAGE_SIZE: usize = 0x1000;
/// Refuse images that could consume an unreasonable amount of host address
/// space even when their headers are internally consistent.
const MAX_IMAGE_SIZE: u32 = 512 * 1024 * 1024;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

/// No thread model exists yet (that is TQ17); events recorded while mapping
/// an image are attributed to this placeholder thread identifier.
const MAIN_THREAD: u64 = 1;

/// A section as actually mapped: its final host-relative extent and the
/// protection applied to it, as opposed to [`tequila_pe::SectionHeader`]'s
/// raw on-disk fields.
#[derive(Debug, Clone)]
pub struct MappedSection {
    pub name: String,
    pub rva: u32,
    pub size: u32,
    pub protection: Protection,
}

/// A PE32+ image mapped into host address space: header and sections
/// copied in, protections applied, ready for relocation (TQ5) and execution
/// (TQ7). The backing reservation is released when this value is dropped.
pub struct MappedImage<'h, H: HostMemory> {
    region: MappedRegion<'h, H>,
    preferred_base: u64,
    entry_point_rva: u32,
    sections: Vec<MappedSection>,
    relocations_applied: usize,
    traits: ImageTraits,
    imports: Vec<ImportedModule>,
    exports: Vec<ExportedFunction>,
    resources: Option<ResourceDirectory>,
    tls: Option<TlsInfo>,
    exception_table: Vec<tequila_pe::RuntimeFunction>,
    exception_table_rva: u32,
}

/// An image's thread-local storage template (its TLS directory), with every
/// address made absolute for where the image really is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsInfo {
    /// The initial contents each thread's copy starts from.
    pub raw_start: u64,
    pub raw_end: u64,
    /// Zero bytes after them in each copy.
    pub zero_fill: u32,
    /// Where the loader stores this module's TLS index (a `DWORD`).
    pub index_address: u64,
    /// A null-terminated array of `PIMAGE_TLS_CALLBACK`s, or 0.
    pub callbacks_address: u64,
}

/// What an export resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportTarget {
    /// Code or data at this host address inside the image.
    Address(usize),
    /// Forwarded to `"OtherDll.Function"` (or `"OtherDll.#ordinal"`);
    /// resolving it means resolving that in another module.
    Forwarder(String),
}

/// How an import names the function it wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKey<'a> {
    Name(&'a str),
    /// The export's ordinal as imports spell it: `Base` plus its index.
    Ordinal(u32),
}

/// Header facts about an image that decide whether, and how, it can be
/// run, carried alongside the mapping so the runtime need not re-parse
/// the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageTraits {
    pub machine: Machine,
    pub is_dll: bool,
    /// The image asks for a stack of this many bytes (`SizeOfStackReserve`).
    pub stack_reserve: u64,
    /// The image has a TLS directory whose data and callbacks this loader
    /// has not set up.
    pub has_tls: bool,
}

impl<'h, H: HostMemory> MappedImage<'h, H> {
    pub fn base(&self) -> usize {
        self.region.base()
    }

    pub fn size(&self) -> usize {
        self.region.len()
    }

    /// True if the image could not be placed at its preferred `ImageBase`,
    /// meaning base relocations had to be applied (see
    /// [`MappedImage::relocations_applied`]) before its code was safe to
    /// execute.
    pub fn needs_rebase(&self) -> bool {
        self.region.base() as u64 != self.preferred_base
    }

    pub fn preferred_base(&self) -> u64 {
        self.preferred_base
    }

    /// How many base relocations were applied while mapping. Zero whenever
    /// [`MappedImage::needs_rebase`] is false, since an image loaded at its
    /// preferred base needs none.
    pub fn relocations_applied(&self) -> usize {
        self.relocations_applied
    }

    pub fn entry_point(&self) -> usize {
        self.region.base() + self.entry_point_rva as usize
    }

    pub fn entry_point_rva(&self) -> u32 {
        self.entry_point_rva
    }

    pub fn traits(&self) -> &ImageTraits {
        &self.traits
    }

    /// Changes protection on pages owned by one mapped section. Windows
    /// `VirtualProtect` uses page granularity even when the requested byte
    /// range is smaller than a page.
    pub fn protect_pages(
        &mut self,
        address: usize,
        size: usize,
        protection: Protection,
    ) -> Result<Protection, ()> {
        if size == 0 {
            return Err(());
        }
        let end = address.checked_add(size).ok_or(())?;
        let start = address & !(PAGE_SIZE - 1);
        let end = end.checked_add(PAGE_SIZE - 1).ok_or(())? & !(PAGE_SIZE - 1);
        let offset = start.checked_sub(self.region.base()).ok_or(())?;
        let offset_end = end.checked_sub(self.region.base()).ok_or(())?;
        if offset_end > self.region.len() {
            return Err(());
        }
        let section = self
            .sections
            .iter_mut()
            .find(|section| {
                let section_start = section.rva as usize & !(PAGE_SIZE - 1);
                let section_end =
                    (section.rva as usize + section.size as usize).next_multiple_of(PAGE_SIZE);
                offset >= section_start && offset_end <= section_end
            })
            .ok_or(())?;
        let old = section.protection;
        self.region
            .protect(offset, offset_end - offset, protection)
            .map_err(|_| ())?;
        section.protection = protection;
        Ok(old)
    }

    /// The modules and functions this image imports, with the location of
    /// each function's Import Address Table slot. The loader has not
    /// filled those slots: until something writes each one (see
    /// [`MappedImage::write_u64`]) the image's calls through them land in
    /// whatever the file put there. Empty for an image that imports
    /// nothing, including one whose linker emitted an empty import
    /// directory.
    pub fn imports(&self) -> &[ImportedModule] {
        &self.imports
    }

    /// The image's resource tree (menus, dialogs, icons, strings, …),
    /// if it has one that parses. Data entries name RVAs in this image.
    /// The image's `RUNTIME_FUNCTION`s (its `.pdata`), sorted as the linker
    /// wrote them, and where that table is (an RVA), for `RtlLookupFunctionEntry`
    /// to hand out pointers into. Empty for an image with none, or whose table
    /// does not parse.
    pub fn exception_table(&self) -> (&[tequila_pe::RuntimeFunction], u32) {
        (&self.exception_table, self.exception_table_rva)
    }

    /// The image's TLS template, if it has a TLS directory.
    pub fn tls(&self) -> Option<TlsInfo> {
        self.tls
    }

    pub fn resources(&self) -> Option<&ResourceDirectory> {
        self.resources.as_ref()
    }

    /// The functions this image exports. Empty for an image with no
    /// export directory.
    pub fn exports(&self) -> &[ExportedFunction] {
        &self.exports
    }

    /// Resolves an export, by name (case-sensitive, as Windows compares
    /// export names) or by ordinal. `None` if the image exports no such
    /// function.
    pub fn export(&self, key: ExportKey<'_>) -> Option<ExportTarget> {
        let found = self.exports.iter().find(|e| match key {
            ExportKey::Name(name) => e.name.as_deref() == Some(name),
            ExportKey::Ordinal(ordinal) => e.ordinal == ordinal,
        })?;
        match (&found.forwarder, found.rva) {
            (Some(forwarder), _) => Some(ExportTarget::Forwarder(forwarder.clone())),
            (None, Some(rva)) => self.rva_to_host(rva).map(ExportTarget::Address),
            // A parsed export has one or the other; an RVA outside the
            // image resolves to nothing rather than a wild address.
            (None, None) => None,
        }
    }

    /// Writes `value` at `rva`, which must lie wholly inside one mapped
    /// section, even if that section is read-only (an IAT often is, once
    /// the image is locked down): its pages are made writable for the
    /// write and returned to the section's protection afterwards.
    pub fn write_u64(&self, rva: u32, value: u64) -> Result<(), LoaderError> {
        let start = rva as usize;
        let end = start.checked_add(8).ok_or(LoaderError::Malformed(
            "write extends past the address space",
        ))?;
        let section = self
            .sections
            .iter()
            .find(|s| start >= s.rva as usize && end <= s.rva as usize + s.size as usize)
            .ok_or(LoaderError::Malformed(
                "write is not inside a single section",
            ))?;

        let page_start = start & !(PAGE_SIZE - 1);
        let page_end = end.next_multiple_of(PAGE_SIZE).min(self.region.len());
        let needs_unlock = !section.protection.write;
        if needs_unlock {
            self.region
                .protect(page_start, page_end - page_start, Protection::READ_WRITE)?;
        }
        let written = self.region.write_at(start, &value.to_le_bytes());
        if needs_unlock {
            // Restore even if the write failed.
            self.region
                .protect(page_start, page_end - page_start, section.protection)?;
        }
        Ok(written?)
    }

    pub fn sections(&self) -> &[MappedSection] {
        &self.sections
    }

    /// Translates an RVA into a host address, if it falls within the
    /// mapped image.
    pub fn rva_to_host(&self, rva: u32) -> Option<usize> {
        if (rva as usize) < self.region.len() {
            Some(self.region.base() + rva as usize)
        } else {
            None
        }
    }

    pub fn region(&self) -> &MappedRegion<'h, H> {
        &self.region
    }
}

fn section_protection(characteristics: u32) -> Protection {
    let protection = Protection {
        read: characteristics & IMAGE_SCN_MEM_READ != 0,
        write: characteristics & IMAGE_SCN_MEM_WRITE != 0,
        execute: characteristics & IMAGE_SCN_MEM_EXECUTE != 0,
    };
    // A section with none of the READ/WRITE/EXECUTE characteristics set is
    // unusual but not itself a reason to reject the file; real loaders
    // treat it as readable rather than producing a completely inaccessible
    // page in the middle of the image.
    if protection == Protection::NONE {
        Protection::READ
    } else {
        protection
    }
}

fn mapped_size(section: &SectionHeader) -> u32 {
    if section.virtual_size != 0 {
        section.virtual_size
    } else {
        section.size_of_raw_data
    }
}

/// Checks that no section's mapped extent overlaps another's or runs past
/// `size_of_image`, so mapping can copy each section's bytes without one
/// clobbering another.
fn validate_layout(sections: &[&SectionHeader], size_of_image: u32) -> Result<(), LoaderError> {
    let mut spans = Vec::with_capacity(sections.len());
    for section in sections {
        let end = section
            .virtual_address
            .checked_add(mapped_size(section))
            .ok_or(LoaderError::Malformed("section extent overflows"))?;
        spans.push((section.virtual_address, end));
    }
    spans.sort_by_key(|&(start, _)| start);

    for span in &spans {
        if span.1 > size_of_image {
            return Err(LoaderError::Malformed("section extends past SizeOfImage"));
        }
    }
    for pair in spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(LoaderError::Malformed("sections overlap"));
        }
    }
    Ok(())
}

/// Parses `data` as a PE32+ image and maps it into `host`'s address space:
/// reserves `SizeOfImage` bytes (preferring `ImageBase`), copies the header
/// and each section's raw data to its virtual address, zero-fills the tail
/// of any section whose virtual size exceeds its raw data (e.g. `.bss`),
/// applies base relocations if the image landed away from its preferred
/// base, and applies each section's final protection.
///
/// An image that could not be placed at its preferred base and carries no
/// base relocations to compensate is rejected, since its embedded absolute
/// addresses would otherwise be silently wrong.
pub fn map_image<'h, H: HostMemory>(
    data: &[u8],
    host: &'h H,
    recorder: Option<&FlightRecorder>,
) -> Result<MappedImage<'h, H>, LoaderError> {
    let started = std::time::Instant::now();
    let image = PeImage::parse(data)?;
    let opt = &image.optional_header;

    if opt.size_of_image == 0 {
        return Err(LoaderError::Malformed("SizeOfImage is zero"));
    }
    if opt.size_of_image > MAX_IMAGE_SIZE {
        return Err(LoaderError::Malformed("SizeOfImage exceeds loader limit"));
    }
    if opt.size_of_headers > opt.size_of_image {
        return Err(LoaderError::Malformed("SizeOfHeaders exceeds SizeOfImage"));
    }
    if opt.address_of_entry_point >= opt.size_of_image {
        return Err(LoaderError::Malformed(
            "AddressOfEntryPoint is outside SizeOfImage",
        ));
    }

    let section_refs: Vec<&SectionHeader> = image.sections.0.iter().collect();
    validate_layout(&section_refs, opt.size_of_image)?;

    let region = MappedRegion::reserve(
        host,
        opt.size_of_image as usize,
        Some(opt.image_base as usize),
    )?;

    // Map everything writable to populate it, then lock each range down to
    // its real protection in a second pass below.
    region.protect(0, region.len(), Protection::READ_WRITE)?;

    let header_len = (opt.size_of_headers as usize)
        .min(data.len())
        .min(region.len());
    region.write_at(0, &data[..header_len])?;

    let mut sections = Vec::with_capacity(section_refs.len());
    for section in &section_refs {
        let offset = section.virtual_address as usize;
        let size = mapped_size(section) as usize;

        let raw_available = data
            .len()
            .saturating_sub(section.pointer_to_raw_data as usize);
        let copy_len = (section.size_of_raw_data as usize)
            .min(size)
            .min(raw_available);
        if copy_len > 0 {
            let start = section.pointer_to_raw_data as usize;
            region.write_at(offset, &data[start..start + copy_len])?;
        }
        if size > copy_len {
            region.zero_at(offset + copy_len, size - copy_len)?;
        }

        sections.push(MappedSection {
            name: section.name(),
            rva: section.virtual_address,
            size: size as u32,
            protection: section_protection(section.characteristics),
        });
    }

    // Relocate while everything is still writable: a relocation site can
    // fall in a section that is about to become read-only (e.g. `.rdata`).
    let delta = region.base() as i64 - opt.image_base as i64;
    let mut relocations_applied = 0usize;
    if delta != 0 {
        let relocations = image.base_relocations()?;
        if relocations.is_empty() {
            return Err(LoaderError::Malformed(
                "image could not be placed at its preferred base and has no base relocations",
            ));
        }
        relocate::apply_relocations(&region, &relocations, delta)?;
        relocations_applied = relocations.len();
    }

    // Baseline lock-down: the header and any inter-section padding become
    // read-only, matching how Windows maps a PE's header block.
    region.protect(0, region.len(), Protection::READ)?;
    for mapped in &sections {
        region.protect(mapped.rva as usize, mapped.size as usize, mapped.protection)?;
    }

    // An image whose import table cannot be read cannot be run, and
    // Windows would refuse to load it, so it is refused here too.
    let imports = image.imports()?;
    let exports = image.exports()?;
    // A damaged resource tree does not prevent unrelated code from running.
    // Resource lookup reports missing data for a tree that cannot be parsed.
    let resources = image.resources().ok().flatten();
    // The TLS directory's addresses are virtual addresses, so they moved
    // with the image (the linker lists them among the relocations, which
    // have been applied to the mapped memory but not to this parse of the
    // file).
    let exception_table = image.exception_table().unwrap_or_default();
    let exception_table_rva = opt
        .data_directory(DataDirectoryIndex::Exception)
        .map_or(0, |d| d.virtual_address);
    let tls = image.tls_directory()?.map(|t| {
        let moved = |a: u64| {
            if a == 0 {
                0
            } else {
                a.wrapping_add(delta as u64)
            }
        };
        TlsInfo {
            raw_start: moved(t.start_address_of_raw_data),
            raw_end: moved(t.end_address_of_raw_data),
            zero_fill: t.size_of_zero_fill,
            index_address: moved(t.address_of_index),
            callbacks_address: moved(t.address_of_callbacks),
        }
    });

    if let Some(recorder) = recorder {
        let top_id = recorder.next_event_id();
        recorder.record(
            EventBuilder::new(
                top_id,
                std::process::id(),
                MAIN_THREAD,
                "tequila-loader",
                "IMAGE.MAP",
            )
            .arguments(serde_json::json!({
                "preferred_base": format!("{:#x}", opt.image_base),
                "actual_base": format!("{:#x}", region.base()),
                "size": region.len(),
                "needs_rebase": region.base() as u64 != opt.image_base,
                "relocations_applied": relocations_applied,
                "section_count": sections.len(),
            }))
            .duration(started.elapsed())
            .build(),
        );
        for mapped in &sections {
            let section_id = recorder.next_event_id();
            recorder.record(
                EventBuilder::new(
                    section_id,
                    std::process::id(),
                    MAIN_THREAD,
                    "tequila-loader",
                    "IMAGE.SECTION.MAP",
                )
                .parent(top_id)
                .arguments(serde_json::json!({
                    "name": mapped.name,
                    "rva": format!("{:#x}", mapped.rva),
                    "size": mapped.size,
                    "protection": mapped.protection.to_string(),
                }))
                .build(),
            );
        }
    }

    Ok(MappedImage {
        region,
        preferred_base: opt.image_base,
        entry_point_rva: opt.address_of_entry_point,
        sections,
        relocations_applied,
        traits: ImageTraits {
            machine: image.coff_header.machine,
            is_dll: image.coff_header.is_dll(),
            stack_reserve: opt.size_of_stack_reserve,
            has_tls: opt.data_directory(DataDirectoryIndex::Tls).is_some(),
        },
        imports,
        exports,
        resources,
        tls,
        exception_table,
        exception_table_rva,
    })
}
