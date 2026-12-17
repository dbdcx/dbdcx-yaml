//! The text of a file of an external source: read as a whole, decompressed, and checked against the size limit and the
//! memory of the extension.

use std::hint::black_box;
use std::io::Read;

use dbdcx::Error;
use dbdcx::functions::HostContext;
use dbdcx::runtime::external_sources::ExternalSource;
use flate2::read::MultiGzDecoder;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    /// By the extension of the path: `.gz` or `.zst`
    Auto,
    None,
    Gzip,
    Zstd,
}

impl Compression {
    pub fn parse(name: &str) -> Result<Self, Error> {
        Ok(match name.to_lowercase().as_str() {
            "auto" | "infer" => Self::Auto,
            "gzip" => Self::Gzip,
            "zstd" => Self::Zstd,
            "" | "none" | "uncompressed" => Self::None,
            other => return Err(Error::new(format!("Unrecognized file compression type \"{other}\""))),
        })
    }

    fn of(self, path: &str) -> Self {
        if self != Self::Auto {
            return self;
        }
        let path = path.split(['?', '#']).next().unwrap_or(path).to_lowercase();
        if path.ends_with(".gz") || path.ends_with(".gzip") {
            Self::Gzip
        } else if path.ends_with(".zst") || path.ends_with(".zstd") {
            Self::Zstd
        } else {
            Self::None
        }
    }
}

/// The text of a file, at most `limit` bytes after decompression.
pub async fn read_text(
    source: &ExternalSource,
    compression: Compression,
    limit: u64,
    cx: &HostContext,
) -> Result<String, Error> {
    let too_large = |size: u64, at_least: bool| {
        let at_least = if at_least { "at least " } else { "" };
        Error::new(format!(
            "YAML file size ({at_least}{size} bytes) exceeds maximum allowed size ({limit} bytes)"
        ))
    };
    if let Some(size) = source.size.filter(|size| *size > limit) {
        return Err(too_large(size, false));
    }
    let mut stream = cx.stream_external_source(source).await?;
    let mut bytes = vec![];
    while let Some(piece) = stream.next().await? {
        if (bytes.len() + piece.len()) as u64 > limit {
            return Err(too_large((bytes.len() + piece.len()) as u64, true));
        }
        bytes.try_reserve(piece.len()).map_err(|_| too_large_for_memory())?;
        bytes.extend_from_slice(&piece);
    }
    let bytes = match compression.of(&source.path) {
        Compression::None | Compression::Auto => bytes,
        Compression::Gzip => decompress(MultiGzDecoder::new(bytes.as_slice()), limit, "gzip")?,
        Compression::Zstd => {
            let decoder = ruzstd::decoding::StreamingDecoder::new(bytes.as_slice())
                .map_err(|e| Error::new(format!("invalid zstd file: {e}")))?;
            decompress(decoder, limit, "zstd")?
        }
    };
    if bytes.len() as u64 > limit {
        return Err(too_large(limit + 1, true));
    }
    check_memory(bytes.len())?;
    String::from_utf8(bytes).map_err(|e| Error::new(format!("the file is not UTF-8: {e}")))
}

fn decompress(reader: impl Read, limit: u64, format: &str) -> Result<Vec<u8>, Error> {
    let mut bytes = vec![];
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::new(format!("invalid {format} file: {e}")))?;
    Ok(bytes)
}

pub fn too_large_for_memory() -> Error {
    Error::new("the file is too large for the memory of the extension")
}

/// The memory of a parsed text, roughly: every scalar is a node of 32 bytes and an allocation for its text.
const TREE_FACTOR: usize = 6;
/// For everything besides the text and its tree, like batches.
const WORKING_MEMORY: usize = 16 * 1024 * 1024;

/// Fails if a text of this size and its tree would not fit in the memory, which depends on the host. An allocation that
/// fails in a library ends the runtime, so this is checked before.
pub fn check_memory(text_bytes: usize) -> Result<(), Error> {
    let bytes = text_bytes.saturating_mul(TREE_FACTOR).saturating_add(WORKING_MEMORY);
    let mut memory = Vec::<u8>::new();
    memory.try_reserve_exact(bytes).map_err(|_| too_large_for_memory())?;
    // Else the compiler may remove the allocation
    black_box(memory);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compression_by_path() {
        assert_eq!(Compression::Auto.of("s3://b/a.yaml.gz"), Compression::Gzip);
        assert_eq!(Compression::Auto.of("a.YML.zst?x=1"), Compression::Zstd);
        assert_eq!(Compression::Auto.of("a.yaml"), Compression::None);
        assert_eq!(Compression::None.of("a.yaml.gz"), Compression::None);
        assert!(Compression::parse("brotli").is_err());
    }

    #[test]
    fn decompression_stops_after_the_limit() {
        use flate2::{Compression as Level, write::GzEncoder};
        use std::io::Write;
        let mut encoder = GzEncoder::new(vec![], Level::default());
        encoder.write_all(&[b'a'; 1000]).unwrap();
        let compressed = encoder.finish().unwrap();
        assert_eq!(
            decompress(MultiGzDecoder::new(compressed.as_slice()), 100, "gzip")
                .unwrap()
                .len(),
            101
        );
        let zstd = ruzstd::encoding::compress_to_vec(&[b'b'; 1000][..], ruzstd::encoding::CompressionLevel::Fastest);
        let decoder = ruzstd::decoding::StreamingDecoder::new(zstd.as_slice()).unwrap();
        assert_eq!(decompress(decoder, 5000, "zstd").unwrap(), [b'b'; 1000]);
    }
}
