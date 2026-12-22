//! Byte offsets to LSP positions, which count UTF-16 code units, and file
//! URIs to paths.
use camino::{Utf8Path, Utf8PathBuf};
use donder_frontend::TextSpan;
use lsp_types::{Position, Range};
use url::Url;

/// The byte offset of each line's start.
pub(crate) struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub(crate) fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(index, _)| index + 1));
        Self { starts }
    }

    pub(crate) fn position(&self, text: &str, offset: usize) -> Position {
        let offset = offset.min(text.len());
        let line = self.starts.partition_point(|&start| start <= offset) - 1;
        let start = self.starts[line];
        let character = text
            .get(start..offset)
            .map_or(0, |prefix| prefix.encode_utf16().count());
        Position::new(line as u32, character as u32)
    }

    pub(crate) fn offset(&self, text: &str, position: Position) -> usize {
        let Some(&start) = self.starts.get(position.line as usize) else {
            return text.len();
        };
        let end = self
            .starts
            .get(position.line as usize + 1)
            .map_or(text.len(), |next| next - 1);
        let line = &text[start..end.max(start)];
        let mut units = 0;
        for (index, character) in line.char_indices() {
            if units >= position.character as usize {
                return start + index;
            }
            units += character.len_utf16();
        }
        start + line.len()
    }

    pub(crate) fn range(&self, text: &str, span: TextSpan) -> Range {
        Range::new(
            self.position(text, span.start),
            self.position(text, span.end),
        )
    }
}

/// The `file:` URI of an absolute path.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn file_uri(path: &Utf8Path) -> Option<String> {
    Url::from_file_path(path).ok().map(String::from)
}

/// The path of a `file:` URI.
#[cfg(not(target_arch = "wasm32"))]
pub fn uri_path(uri: &str) -> Option<Utf8PathBuf> {
    let path = Url::parse(uri).ok()?.to_file_path().ok()?;
    Utf8PathBuf::from_path_buf(path).ok()
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn file_uri(path: &Utf8Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let mut url = Url::parse("file:///").ok()?;
    url.path_segments_mut()
        .ok()?
        .clear()
        .extend(path.as_str().split('/').skip(1));
    Some(url.into())
}
#[cfg(target_arch = "wasm32")]
pub fn uri_path(uri: &str) -> Option<Utf8PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.host().is_some() {
        return None;
    }
    let path = percent_encoding::percent_decode_str(url.path())
        .decode_utf8()
        .ok()?;
    Some(Utf8PathBuf::from(path.as_ref()))
}
