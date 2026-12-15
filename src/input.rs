use crate::error::ProviderError;
use dekopon_provider_sdk::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error;

pub(crate) const MAX_TITLE_BYTES: usize = 255;
pub(crate) const MAX_CURSOR_BYTES: usize = 2 * 1024;

pub(crate) const DEFAULT_SEARCH_LIMIT: usize = 5;
pub(crate) const MAX_SEARCH_LIMIT: usize = 10;
pub(crate) const DEFAULT_PAGE_CHARS: usize = 900;
pub(crate) const MAX_PAGE_CHARS: usize = 8_000;
pub(crate) const DEFAULT_OUTLINE_SECTIONS: usize = 30;
pub(crate) const MAX_OUTLINE_SECTIONS: usize = 60;
pub(crate) const DEFAULT_SECTION_CHARS: usize = 3_000;
pub(crate) const MAX_SECTION_CHARS: usize = 8_000;
pub(crate) const MAX_SECTION_INDEXES: usize = 10;
// Twenty remains below the 14,000-byte projection budget even when every 255-byte title
// consists entirely of JSON-escaped bytes and the cursor consumes its full 2 KiB allowance.
pub(crate) const DEFAULT_LINK_LIMIT: usize = 20;
pub(crate) const MAX_LINK_LIMIT: usize = 20;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    /// Search phrase: 1–256 non-control characters; insource: is forbidden, with no raw query passthrough.
    #[schemars(length(min = 1, max = 256))]
    pub(crate) query: String,
    /// Maximum candidates from one API page.
    #[serde(default = "default_search_limit")]
    #[schemars(range(min = 1, max = 10))]
    pub(crate) limit: usize,
    /// Copy the cursor from the preceding identical `wikipedia search` unchanged; do not edit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 2048))]
    pub(crate) cursor: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageInput {
    /// Exact title from `wikipedia search`; Wikipedia resolves redirects only on its own origin.
    #[schemars(length(min = 1, max = 255))]
    pub(crate) title: String,
    /// Maximum Unicode characters in the compact lead; when `truncated` is true, ask again with a larger `max_chars`.
    #[serde(default = "default_page_chars")]
    #[schemars(range(min = 1, max = MAX_PAGE_CHARS))]
    pub(crate) max_chars: usize,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OutlineInput {
    /// Canonical or redirecting Wikipedia title from search or page.
    #[schemars(length(min = 1, max = 255))]
    pub(crate) title: String,
    /// Maximum sections; continuation is never drained automatically.
    #[serde(default = "default_outline_sections")]
    #[schemars(range(min = 1, max = 60))]
    pub(crate) max_sections: usize,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SectionInput {
    /// The title used for `wikipedia outline`.
    #[schemars(length(min = 1, max = 255))]
    pub(crate) title: String,
    /// One index copied exactly from `wikipedia outline`, or up to 10 distinct ones read in order; headings are not selectors.
    pub(crate) section_index: SectionIndex,
    /// Maximum Unicode characters in each selected section's plaintext.
    #[serde(default = "default_section_chars")]
    #[schemars(range(min = 1, max = 8000))]
    pub(crate) max_chars: usize,
}

// One index stays a string on the wire, as it was before several could be read at once, so a
// single-section proposal is unchanged; several travel as an array.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub(crate) enum SectionIndex {
    One(#[schemars(length(min = 1, max = 32))] String),
    Many(#[schemars(length(min = 1, max = 10), inner(length(min = 1, max = 32)))] Vec<String>),
}

impl SectionIndex {
    pub(crate) fn as_slice(&self) -> &[String] {
        match self {
            Self::One(index) => std::slice::from_ref(index),
            Self::Many(indexes) => indexes,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinksInput {
    /// Canonical or redirecting title of the page whose article links are listed.
    #[schemars(length(min = 1, max = 255))]
    pub(crate) title: String,
    /// Maximum main-namespace links returned from one API page.
    #[serde(default = "default_link_limit")]
    #[schemars(range(min = 1, max = 20))]
    pub(crate) limit: usize,
    /// Copy the cursor from the preceding identical `wikipedia links` unchanged; do not edit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 2048))]
    pub(crate) cursor: Option<String>,
}

pub(crate) fn parse_search(value: Value) -> Result<SearchInput, ProviderError> {
    let input: SearchInput = decode(value)?;
    validate_query(&input.query)?;
    validate_limit(input.limit, MAX_SEARCH_LIMIT)?;
    validate_cursor_shape(input.cursor.as_deref())?;
    Ok(input)
}

pub(crate) fn parse_page(value: Value) -> Result<PageInput, ProviderError> {
    let input: PageInput = decode(value)?;
    validate_title(&input.title)?;
    validate_limit(input.max_chars, MAX_PAGE_CHARS)?;
    Ok(input)
}

pub(crate) fn parse_outline(value: Value) -> Result<OutlineInput, ProviderError> {
    let input: OutlineInput = decode(value)?;
    validate_title(&input.title)?;
    validate_limit(input.max_sections, MAX_OUTLINE_SECTIONS)?;
    Ok(input)
}

pub(crate) fn parse_section(value: Value) -> Result<SectionInput, ProviderError> {
    let input: SectionInput = decode(value)?;
    validate_title(&input.title)?;
    let indexes = input.section_index.as_slice();
    if !(1..=MAX_SECTION_INDEXES).contains(&indexes.len()) {
        return Err(error::section_index_count());
    }
    for (position, index) in indexes.iter().enumerate() {
        validate_section_index(index)?;
        if indexes[..position].contains(index) {
            return Err(error::repeated_section_index());
        }
    }
    validate_limit(input.max_chars, MAX_SECTION_CHARS)?;
    Ok(input)
}

pub(crate) fn parse_links(value: Value) -> Result<LinksInput, ProviderError> {
    let input: LinksInput = decode(value)?;
    validate_title(&input.title)?;
    validate_limit(input.limit, MAX_LINK_LIMIT)?;
    validate_cursor_shape(input.cursor.as_deref())?;
    Ok(input)
}

fn decode<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, ProviderError> {
    serde_json::from_value(value).map_err(|_| error::invalid_input())
}

pub(crate) fn validate_query(query: &str) -> Result<(), ProviderError> {
    let scalars = query.chars().count();
    if !(1..=256).contains(&scalars)
        || query.trim().is_empty()
        || query.chars().any(char::is_control)
        || query.to_ascii_lowercase().contains("insource:")
    {
        return Err(error::invalid_query());
    }
    Ok(())
}

pub(crate) fn validate_title(title: &str) -> Result<(), ProviderError> {
    if !valid_title(title) {
        return Err(error::invalid_title());
    }
    Ok(())
}

pub(crate) fn valid_title(title: &str) -> bool {
    !title.trim().is_empty()
        && title.len() <= MAX_TITLE_BYTES
        && !title.chars().any(char::is_control)
}

pub(crate) fn validate_section_index(index: &str) -> Result<(), ProviderError> {
    if index.is_empty()
        || index.len() > 32
        || index
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(error::invalid_section_index());
    }
    Ok(())
}

fn validate_limit(value: usize, maximum: usize) -> Result<(), ProviderError> {
    if !(1..=maximum).contains(&value) {
        return Err(error::invalid_input());
    }
    Ok(())
}

fn validate_cursor_shape(cursor: Option<&str>) -> Result<(), ProviderError> {
    if let Some(cursor) = cursor
        && (cursor.is_empty()
            || cursor.len() > MAX_CURSOR_BYTES
            || !cursor
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    {
        return Err(error::invalid_cursor());
    }
    Ok(())
}

fn default_search_limit() -> usize {
    DEFAULT_SEARCH_LIMIT
}

fn default_page_chars() -> usize {
    DEFAULT_PAGE_CHARS
}

fn default_outline_sections() -> usize {
    DEFAULT_OUTLINE_SECTIONS
}

fn default_section_chars() -> usize {
    DEFAULT_SECTION_CHARS
}

fn default_link_limit() -> usize {
    DEFAULT_LINK_LIMIT
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{parse_links, parse_outline, parse_page, parse_search, parse_section};

    #[test]
    fn strict_objects_fail_before_http() {
        for input in [
            json!({"query": "Ada", "extra": true}),
            json!({"query": "Ada", "language": "EN"}),
            json!({"query": "Ada", "language": "meta"}),
            json!({"query": "Ada", "limit": 0}),
            json!({"query": "Ada", "limit": 11}),
        ] {
            assert!(parse_search(input).is_err());
        }
    }

    #[test]
    fn query_bounds_count_unicode_scalars_and_block_insource() {
        assert!(parse_search(json!({"query": "😀".repeat(256)})).is_ok());
        for query in [
            String::new(),
            "   ".to_owned(),
            "x\nnext".to_owned(),
            "INSOURCE:password".to_owned(),
            "😀".repeat(257),
        ] {
            let error = parse_search(json!({"query": query})).expect_err("query must fail");
            assert_eq!(error.code(), "invalid_query");
        }
    }

    #[test]
    fn titles_use_utf8_byte_bounds_and_indices_forbid_whitespace() {
        assert!(parse_page(json!({"title": "é".repeat(127)})).is_ok());
        let error = parse_page(json!({"title": "é".repeat(128)})).expect_err("256 bytes fails");
        assert_eq!(error.code(), "invalid_title");

        for index in ["", "1 2", "1\n2", &"x".repeat(33)] {
            let error = parse_section(json!({"title": "Ada Lovelace", "section_index": index}))
                .expect_err("index must fail");
            assert_eq!(error.code(), "invalid_input");
            let error =
                parse_section(json!({"title": "Ada Lovelace", "section_index": ["1", index]}))
                    .expect_err("every listed index must pass the same check");
            assert_eq!(error.code(), "invalid_input");
        }
    }

    #[test]
    fn every_numeric_ceiling_is_enforced_natively() {
        assert!(parse_page(json!({"title": "Ada", "max_chars": 8_000})).is_ok());
        assert!(parse_page(json!({"title": "Ada", "max_chars": 8_001})).is_err());
        assert!(parse_outline(json!({"title": "Ada", "max_sections": 60})).is_ok());
        assert!(parse_outline(json!({"title": "Ada", "max_sections": 61})).is_err());
        assert!(
            parse_section(json!({
                "title": "Ada",
                "section_index": "1",
                "max_chars": 8_000
            }))
            .is_ok()
        );
        assert!(
            parse_section(json!({
                "title": "Ada",
                "section_index": "1",
                "max_chars": 8_001
            }))
            .is_err()
        );
        let indexes: Vec<String> = (1..=11).map(|index| index.to_string()).collect();
        assert!(parse_section(json!({"title": "Ada", "section_index": indexes[..10]})).is_ok());
        assert!(parse_section(json!({"title": "Ada", "section_index": indexes})).is_err());
        assert!(parse_links(json!({"title": "Ada", "limit": 20})).is_ok());
        assert!(parse_links(json!({"title": "Ada", "limit": 21})).is_err());
    }

    #[test]
    fn cursors_are_lexically_bounded_before_decoding() {
        for cursor in ["=padding", "has space", &"x".repeat(2049)] {
            let error = parse_links(json!({"title": "Ada", "cursor": cursor}))
                .expect_err("cursor must fail");
            assert_eq!(error.code(), "invalid_cursor");
        }
    }
}
