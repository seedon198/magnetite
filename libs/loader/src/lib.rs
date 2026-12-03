#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Pure program loading for user space
//! ([ADR 0024](../../docs/adr/0024-user-space-loader.md)): turn an ELF image
//! into the pages a new task needs, each with its access and bytes. What
//! mapping a page means is the caller's [`Target`], so this is host-tested.

#[cfg(test)]
mod tests;

const PAGE: u64 = 4096;

/// What a page may be used for besides reading; never both (W^X).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read only.
    Read,
    /// Read and write.
    Write,
    /// Read and execute.
    Execute,
}

/// The address space being built.
pub trait Target {
    /// Why a page could not be mapped.
    type Error;

    /// Map a zeroed page at `page` with `access`, holding `bytes` from offset
    /// `at` within it.
    ///
    /// # Errors
    /// The target's own.
    fn map(&mut self, page: u64, access: Access, at: u64, bytes: &[u8]) -> Result<(), Self::Error>;
}

/// Why a program was not loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error<E> {
    /// The image was refused; nothing was mapped.
    Elf(elf::ElfError),
    /// The target failed; the pages before this one stay mapped.
    Target(E),
}

/// Map `image`'s segments and a stack of `stack_pages` below `stack_top` into
/// `target`, and return the entry point. Segments must end at or below
/// `limit`, and leave one unmapped guard page under the stack.
///
/// # Errors
/// [`Error::Elf`] before anything is mapped, or [`Error::Target`].
pub fn load<T: Target>(
    image: &[u8],
    limit: u64,
    stack_top: u64,
    stack_pages: u64,
    target: &mut T,
) -> Result<u64, Error<T::Error>> {
    let guard = stack_top.saturating_sub((stack_pages + 1) * PAGE);
    let elf = elf::parse(image, limit.min(guard)).map_err(Error::Elf)?;
    for segment in elf.segments() {
        let access = match (segment.writable, segment.executable) {
            (true, _) => Access::Write,
            (false, true) => Access::Execute,
            (false, false) => Access::Read,
        };
        for page in segment.load_plan() {
            // `parse` checked that the segment's bytes lie inside the image.
            let from = page.file_offset as usize;
            let bytes = &image[from..from + page.len as usize];
            target
                .map(page.page, access, page.frame_offset, bytes)
                .map_err(Error::Target)?;
        }
    }
    for i in (1..=stack_pages).rev() {
        target
            .map(stack_top - i * PAGE, Access::Write, 0, &[])
            .map_err(Error::Target)?;
    }
    Ok(elf.entry)
}
