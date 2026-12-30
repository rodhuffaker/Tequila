use crate::error::PeError;
use crate::optional::DataDirectory;
use crate::reader::{read_u32, read_u64};
use crate::sections::SectionTable;

/// `IMAGE_TLS_DIRECTORY64`. The address fields are virtual addresses (i.e.
/// `ImageBase`-relative once loaded), not file-relative RVAs, so they are
/// recorded as-is rather than translated through the section table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsDirectory {
    pub start_address_of_raw_data: u64,
    pub end_address_of_raw_data: u64,
    pub address_of_index: u64,
    pub address_of_callbacks: u64,
    pub size_of_zero_fill: u32,
    pub characteristics: u32,
}

pub fn parse_tls(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<TlsDirectory, PeError> {
    if dir.size < 40 {
        return Err(PeError::Malformed(
            "TLS directory is smaller than its structure",
        ));
    }
    let offset = sections
        .rva_to_offset(dir.virtual_address)
        .ok_or(PeError::Malformed("TLS directory"))?;
    Ok(TlsDirectory {
        start_address_of_raw_data: read_u64(data, offset as usize, "TLS StartAddressOfRawData")?,
        end_address_of_raw_data: read_u64(data, offset as usize + 8, "TLS EndAddressOfRawData")?,
        address_of_index: read_u64(data, offset as usize + 16, "TLS AddressOfIndex")?,
        address_of_callbacks: read_u64(data, offset as usize + 24, "TLS AddressOfCallBacks")?,
        size_of_zero_fill: read_u32(data, offset as usize + 32, "TLS SizeOfZeroFill")?,
        characteristics: read_u32(data, offset as usize + 36, "TLS Characteristics")?,
    })
}

/// `IMAGE_TLS_DIRECTORY32`: the PE32 counterpart of [`TlsDirectory`]. Not
/// the same struct with narrower fields plugged in — it is a genuinely
/// different, 24-byte layout (`IMAGE_TLS_DIRECTORY64` is 40), so reusing
/// [`parse_tls`] against a real PE32 image's TLS directory would read
/// every field at the wrong offset (found as a real bug: an earlier
/// version of [`crate::PeImage32::tls_directory`] called [`parse_tls`]
/// directly). The address fields are virtual addresses (`ImageBase`-
/// relative once loaded), same as the 64-bit version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsDirectory32 {
    pub start_address_of_raw_data: u32,
    pub end_address_of_raw_data: u32,
    pub address_of_index: u32,
    pub address_of_callbacks: u32,
    pub size_of_zero_fill: u32,
    pub characteristics: u32,
}

pub fn parse_tls32(
    data: &[u8],
    sections: &SectionTable,
    dir: DataDirectory,
) -> Result<TlsDirectory32, PeError> {
    if dir.size < 24 {
        return Err(PeError::Malformed(
            "TLS directory is smaller than its structure",
        ));
    }
    let offset = sections
        .rva_to_offset(dir.virtual_address)
        .ok_or(PeError::Malformed("TLS directory"))?;
    Ok(TlsDirectory32 {
        start_address_of_raw_data: read_u32(data, offset as usize, "TLS StartAddressOfRawData")?,
        end_address_of_raw_data: read_u32(data, offset as usize + 4, "TLS EndAddressOfRawData")?,
        address_of_index: read_u32(data, offset as usize + 8, "TLS AddressOfIndex")?,
        address_of_callbacks: read_u32(data, offset as usize + 12, "TLS AddressOfCallBacks")?,
        size_of_zero_fill: read_u32(data, offset as usize + 16, "TLS SizeOfZeroFill")?,
        characteristics: read_u32(data, offset as usize + 20, "TLS Characteristics")?,
    })
}
