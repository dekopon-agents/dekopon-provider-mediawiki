use dekopon_provider_sdk::provider::endpoint::Base;
use std::collections::HashSet;

use crate::error::ProviderError;
use dekopon_provider_sdk::provider::{Header, HttpError, Request, Response, method};
use serde::{Deserialize, Serialize};

use crate::{
    budget,
    cursor::{self, Continuation, ToolKind},
    error::{self, Operation},
    html_text,
    input::{self, LinksInput, OutlineInput, PageInput, SearchInput, SectionInput},
};

const USER_AGENT: &str = "dekopon-provider-mediawiki/0.1.0 (+https://github.com/dekopon-agents/dekopon-provider-mediawiki)";
const MAX_UPSTREAM_BODY_BYTES: usize = 1024 * 1024;
const MAX_SNIPPET_CHARACTERS: usize = 280;
const MAX_SNIPPET_BYTES: usize = 320;
const MAX_DESCRIPTION_CHARACTERS: usize = 512;
const MAX_DESCRIPTION_BYTES: usize = 1_024;
const MAX_HEADING_CHARACTERS: usize = 256;
const MAX_HEADING_BYTES: usize = 512;
const MAX_ANCHOR_BYTES: usize = 768;
const MAX_REDIRECTS: usize = 16;
const MAX_TIMESTAMP_BYTES: usize = 64;

pub(crate) type Send<'a> = &'a mut dyn FnMut(Request) -> Result<Response, HttpError>;

pub(crate) fn search(
    input: SearchInput,
    base: &Base,
    send: Send<'_>,
) -> Result<serde_json::Value, ProviderError> {
    let (continuation, depth, had_cursor) = decode_cursor(
        input.cursor.as_deref(),
        ToolKind::Search,
        base.as_str(),
        &input.query,
        input.limit,
    )?;
    let mut request = ApiRequest::new(base, "query");
    request
        .pair("list", "search")
        .pair("srnamespace", "0")
        .pair("srprop", "snippet|wordcount|timestamp")
        .pair("srlimit", input.limit.to_string())
        .pair("srsearch", &input.query);
    append_continuation(&mut request, continuation.as_ref());

    let response: SearchResponse = execute(send, request.finish()?, Operation::Search, had_cursor)?;
    let query = response.query.ok_or_else(error::upstream_error)?;
    if query.search.len() > input.limit {
        return Err(error::upstream_error());
    }

    let mut results = Vec::with_capacity(query.search.len());
    for result in query.search {
        if result.ns != 0 || result.pageid == 0 {
            return Err(error::upstream_error());
        }
        let title = upstream_title(result.title, Operation::Search)?;
        if result.timestamp.is_empty()
            || result.timestamp.len() > MAX_TIMESTAMP_BYTES
            || result.timestamp.chars().any(char::is_control)
        {
            return Err(error::upstream_error());
        }
        let rendered = render_html(&result.snippet)?;
        let snippet = budget::compact_plain_text(&rendered.text);
        let (snippet, _) =
            budget::truncate_text(&snippet, MAX_SNIPPET_CHARACTERS, MAX_SNIPPET_BYTES);
        results.push(SearchResult {
            page_id: result.pageid,
            title,
            snippet,
            word_count: result.wordcount,
            modified: result.timestamp,
        });
    }

    let next_page = cursor::encode_next(
        response.continuation,
        ToolKind::Search,
        base.as_str(),
        &input.query,
        input.limit,
        depth,
    )?;
    let mut output = SearchOutput {
        results,
        total_hits: query.searchinfo.totalhits,
        next_cursor: next_page.cursor,
        pagination_capped: next_page.pagination_capped,
    };
    shrink_search_to_fit(&mut output)?;
    budget::finish(&output)
}

pub(crate) fn page(
    input: PageInput,
    base: &Base,
    send: Send<'_>,
) -> Result<serde_json::Value, ProviderError> {
    let mut request = ApiRequest::new(base, "query");
    request
        .pair("prop", "extracts|description|info|pageprops")
        .pair("redirects", "1")
        .pair("converttitles", "1")
        .pair("exintro", "1")
        .pair("explaintext", "1")
        .pair("exlimit", "1")
        .pair("titles", &input.title);

    let response: PageResponse = execute(send, request.finish()?, Operation::Page, false)?;
    let query = response.query.ok_or_else(error::upstream_error)?;
    let page = one_page(query.pages, Operation::Page)?;
    if page.invalid {
        return Err(error::invalid_title());
    }
    let ns = page.ns.ok_or_else(|| error::malformed(Operation::Page))?;
    if page.missing || ns != 0 {
        return Err(error::not_found());
    }
    let page_id = positive(page.pageid, Operation::Page)?;
    let revision_id = positive(page.lastrevid, Operation::Page)?;
    let title = upstream_title(page.title, Operation::Page)?;
    let extract = page.extract.ok_or_else(error::upstream_error)?;

    let mut truncated = false;
    let lead = budget::compact_plain_text(&extract);
    let (lead, lead_truncated) =
        budget::truncate_text(&lead, input.max_chars, input.max_chars.saturating_mul(4));
    truncated |= lead_truncated;

    let description = match page.description {
        Some(description) => {
            let description = budget::compact_plain_text(&description);
            let (description, was_truncated) = budget::truncate_text(
                &description,
                MAX_DESCRIPTION_CHARACTERS,
                MAX_DESCRIPTION_BYTES,
            );
            truncated |= was_truncated;
            (!description.is_empty()).then_some(description)
        }
        None => None,
    };

    let (redirects, redirects_truncated) = collect_redirects(
        query.normalized,
        query.converted,
        query.redirects,
        Operation::Page,
    )?;
    truncated |= redirects_truncated;
    let wikidata_id = validate_wikidata(page.pageprops.wikibase_item)?;
    let is_disambiguation = page.pageprops.disambiguation.is_some();
    let url = page_url(base, &title, None)?;
    let mut output = PageOutput {
        requested_title: input.title,
        title,
        page_id,
        revision_id,
        description,
        lead,
        url,
        wikidata_id,
        is_disambiguation,
        redirects,
        truncated,
    };
    shrink_page_to_fit(&mut output)?;
    budget::finish(&output)
}

pub(crate) fn outline(
    input: OutlineInput,
    base: &Base,
    send: Send<'_>,
) -> Result<serde_json::Value, ProviderError> {
    let parsed = fetch_outline(send, base, &input.title)?;
    let selectable: Vec<RawSection> = parsed
        .sections
        .into_iter()
        .filter(|section| !section.index.is_empty())
        .collect();
    let mut truncated = selectable.len() > input.max_sections;
    let mut sections = Vec::with_capacity(selectable.len().min(input.max_sections));
    for section in selectable.into_iter().take(input.max_sections) {
        let (section, section_truncated) = project_outline_section(section, Operation::Outline)?;
        truncated |= section_truncated;
        sections.push(section);
    }
    let mut output = OutlineOutput {
        title: parsed.title,
        page_id: parsed.page_id,
        revision_id: parsed.revision_id,
        sections,
        truncated,
    };
    while !budget::projected_fits(&output) && !output.sections.is_empty() {
        output.sections.pop();
        output.truncated = true;
    }
    budget::finish(&output)
}

pub(crate) fn section(
    input: SectionInput,
    base: &Base,
    send: Send<'_>,
) -> Result<serde_json::Value, ProviderError> {
    let outline = fetch_outline(send, base, &input.title)?;
    // Every index is checked against the outline before any section is read, so a stale index
    // costs no section request.
    let mut selected = input
        .section_index
        .as_slice()
        .iter()
        .map(|index| select_section(&outline.sections, index))
        .collect::<Result<Vec<_>, _>>()?;

    if selected.len() == 1 {
        let section = read_section(send, base, &outline, selected.remove(0), input.max_chars)?;
        let mut output = SectionOutput {
            title: outline.title,
            page_id: outline.page_id,
            revision_id: outline.revision_id,
            section,
        };
        shrink_section_to_fit(&mut output, |output| &mut output.section)?;
        return budget::finish(&output);
    }

    let mut output = SectionsOutput {
        title: outline.title.clone(),
        page_id: outline.page_id,
        revision_id: outline.revision_id,
        sections: Vec::with_capacity(selected.len()),
        truncated: false,
        stopped: None,
    };
    for selected in selected {
        let index = selected.index;
        let section = match read_section(send, base, &outline, selected, input.max_chars) {
            Ok(section) => section,
            Err(cause) if output.sections.is_empty() => return Err(cause),
            Err(cause) => {
                let message = format!("section {index} wasn't read: {cause}");
                output.truncated = true;
                output.stopped = Some(&message);
                while !budget::projected_fits(&output) && !output.sections.is_empty() {
                    output.sections.pop();
                }
                return Err(ProviderError::Stopped {
                    output: budget::finish(&output)?,
                    message,
                    cause: Box::new(cause),
                });
            }
        };
        output.sections.push(section);
        if budget::projected_fits(&output) {
            continue;
        }
        // As in outline, the first section that does not fit is dropped with every later index,
        // and no later section is read. A first section that overflows alone shrinks instead, as
        // the one-index path does, and then fills the output.
        if output.sections.len() > 1 {
            output.sections.pop();
        } else {
            shrink_section_to_fit(&mut output, |output| &mut output.sections[0])?;
        }
        output.truncated = true;
        break;
    }
    budget::finish(&output)
}

pub(crate) fn links(
    input: LinksInput,
    base: &Base,
    send: Send<'_>,
) -> Result<serde_json::Value, ProviderError> {
    let (continuation, depth, had_cursor) = decode_cursor(
        input.cursor.as_deref(),
        ToolKind::Links,
        base.as_str(),
        &input.title,
        input.limit,
    )?;
    let mut request = ApiRequest::new(base, "query");
    request
        .pair("prop", "links")
        .pair("plnamespace", "0")
        .pair("pllimit", input.limit.to_string())
        .pair("redirects", "1")
        .pair("converttitles", "1")
        .pair("titles", &input.title);
    append_continuation(&mut request, continuation.as_ref());

    let response: LinksResponse = execute(send, request.finish()?, Operation::Links, had_cursor)?;
    let query = response.query.ok_or_else(error::upstream_error)?;
    let page = one_page(query.pages, Operation::Links)?;
    if page.invalid {
        return Err(error::invalid_title());
    }
    let ns = page.ns.ok_or_else(|| error::malformed(Operation::Links))?;
    if page.missing || ns != 0 {
        return Err(error::not_found());
    }
    let page_id = positive(page.pageid, Operation::Links)?;
    let title = upstream_title(page.title, Operation::Links)?;
    let raw_links = page.links.unwrap_or_default();
    if raw_links.len() > input.limit {
        return Err(error::upstream_error());
    }
    let mut links = Vec::with_capacity(raw_links.len());
    for link in raw_links {
        if link.ns != 0 {
            return Err(error::upstream_error());
        }
        links.push(Link {
            title: upstream_title(link.title, Operation::Links)?,
        });
    }
    let next_page = cursor::encode_next(
        response.continuation,
        ToolKind::Links,
        base.as_str(),
        &input.title,
        input.limit,
        depth,
    )?;
    budget::finish(&LinksOutput {
        title,
        page_id,
        links,
        next_cursor: next_page.cursor,
        pagination_capped: next_page.pagination_capped,
    })
}

fn fetch_outline(
    send: Send<'_>,
    base: &Base,
    requested_title: &str,
) -> Result<ResolvedOutline, ProviderError> {
    // Resolve namespace and revision before parsing. This keeps outline/section inside the same
    // main-namespace boundary as search, page, and links and pins the following parse call.
    let mut resolve = ApiRequest::new(base, "query");
    resolve
        .pair("prop", "info")
        .pair("redirects", "1")
        .pair("converttitles", "1")
        .pair("titles", requested_title);
    let response: ResolveResponse = execute(send, resolve.finish()?, Operation::Outline, false)?;
    let query = response.query.ok_or_else(error::parse_failed)?;
    let page = one_page(query.pages, Operation::Outline)?;
    if page.invalid {
        return Err(error::invalid_title());
    }
    let ns = page
        .ns
        .ok_or_else(|| error::malformed(Operation::Outline))?;
    if page.missing || ns != 0 {
        return Err(error::not_found());
    }
    let page_id = positive(page.pageid, Operation::Outline)?;
    let revision_id = positive(page.lastrevid, Operation::Outline)?;
    let title = upstream_title(page.title, Operation::Outline)?;

    let mut parse = ApiRequest::new(base, "parse");
    parse
        .pair("oldid", revision_id.to_string())
        .pair("prop", "sections|revid");
    let response: OutlineResponse = execute(send, parse.finish()?, Operation::Outline, false)?;
    let parsed = response.parse.ok_or_else(error::parse_failed)?;
    if parsed.pageid != page_id || parsed.revid != revision_id || parsed.title != title {
        return Err(error::parse_failed());
    }
    Ok(ResolvedOutline {
        title,
        page_id,
        revision_id,
        sections: parsed.sections,
    })
}

struct SelectedSection<'a> {
    index: &'a str,
    heading: String,
    heading_truncated: bool,
    anchor: &'a str,
}

fn select_section<'a>(
    sections: &'a [RawSection],
    index: &str,
) -> Result<SelectedSection<'a>, ProviderError> {
    let selected = sections
        .iter()
        .find(|section| section.index == index)
        .ok_or_else(error::no_such_section)?;
    let (heading, heading_truncated) = decode_heading(&selected.line, Operation::Section)?;
    validate_anchor(&selected.anchor, Operation::Section)?;
    Ok(SelectedSection {
        index: &selected.index,
        heading,
        heading_truncated,
        anchor: &selected.anchor,
    })
}

fn read_section(
    send: Send<'_>,
    base: &Base,
    outline: &ResolvedOutline,
    selected: SelectedSection<'_>,
    max_chars: usize,
) -> Result<SectionPart, ProviderError> {
    let mut request = ApiRequest::new(base, "parse");
    request
        .pair("oldid", outline.revision_id.to_string())
        .pair("section", selected.index)
        .pair("prop", "text|revid");
    let response: SectionResponse = execute(send, request.finish()?, Operation::Section, false)?;
    let parsed = response.parse.ok_or_else(error::parse_failed)?;
    if parsed.pageid != outline.page_id
        || parsed.revid != outline.revision_id
        || parsed.title != outline.title
        || parsed.pageid == 0
        || parsed.revid == 0
    {
        return Err(error::parse_failed());
    }

    let rendered = render_html(&parsed.text)?;
    let text = html_text::remove_repeated_heading(rendered.text, &selected.heading);
    let (text, text_truncated) =
        budget::truncate_text(&text, max_chars, max_chars.saturating_mul(4));
    let truncated = selected.heading_truncated || rendered.truncated || text_truncated;
    let url = page_url(base, &outline.title, Some(selected.anchor))?;
    Ok(SectionPart {
        index: selected.index.to_owned(),
        heading: selected.heading,
        text,
        url,
        truncated,
    })
}

fn decode_cursor(
    encoded: Option<&str>,
    tool: ToolKind,
    base: &str,
    subject: &str,
    limit: usize,
) -> Result<(Option<Continuation>, u8, bool), ProviderError> {
    match encoded {
        Some(encoded) => {
            let state = cursor::decode(encoded, tool, base, subject, limit)?;
            Ok((Some(state.continuation), state.depth, true))
        }
        None => Ok((None, 0, false)),
    }
}

fn append_continuation(request: &mut ApiRequest, continuation: Option<&Continuation>) {
    let Some(continuation) = continuation else {
        return;
    };
    if let Some(value) = &continuation.generic {
        request.pair("continue", value);
    }
    if let Some(value) = continuation.sroffset {
        request.pair("sroffset", value.to_string());
    }
    if let Some(value) = &continuation.srcontinue {
        request.pair("srcontinue", value);
    }
    if let Some(value) = &continuation.plcontinue {
        request.pair("plcontinue", value);
    }
}

struct ApiRequest {
    base: Base,
    parameters: Vec<(String, String)>,
}

impl ApiRequest {
    fn new(base: &Base, action: &str) -> Self {
        Self {
            base: base.clone(),
            parameters: vec![
                ("action".to_owned(), action.to_owned()),
                ("format".to_owned(), "json".to_owned()),
                ("formatversion".to_owned(), "2".to_owned()),
                ("errorformat".to_owned(), "plaintext".to_owned()),
                ("maxlag".to_owned(), "5".to_owned()),
            ],
        }
    }

    fn pair(&mut self, name: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.parameters.push((name.into(), value.into()));
        self
    }

    fn finish(self) -> Result<Request, ProviderError> {
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        for (name, value) in self.parameters {
            serializer.append_pair(&name, &value);
        }
        let query = serializer.finish();
        let uri = self
            .base
            .join(&format!("/w/api.php?{query}"))
            .map_err(|_| error::invalid_request())?;
        Ok(Request::new(method::GET, uri)
            .map_err(|_| error::invalid_request())?
            .with_header(
                Header::text("accept", "application/json").map_err(|_| error::invalid_request())?,
            )
            .with_header(
                Header::text("user-agent", USER_AGENT).map_err(|_| error::invalid_request())?,
            ))
    }
}

fn retry_after(headers: &[Header]) -> Option<u64> {
    let value = headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("retry-after"))?
        .value
        .trim_ascii();
    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }
    value.iter().try_fold(0_u64, |seconds, digit| {
        seconds
            .checked_mul(10)?
            .checked_add(u64::from(digit - b'0'))
    })
}

fn execute<T: for<'de> Deserialize<'de>>(
    send: Send<'_>,
    request: Request,
    operation: Operation,
    had_cursor: bool,
) -> Result<T, ProviderError> {
    let response = send(request).map_err(|failure| error::transport(&failure))?;
    let wait = retry_after(&response.headers);
    if response.status != 200 {
        return Err(error::status(response.status, wait));
    }
    if response.body.len() > MAX_UPSTREAM_BODY_BYTES {
        return Err(error::response_too_large());
    }
    let reply: ApiResponse<T> =
        serde_json::from_slice(&response.body).map_err(|_| error::malformed(operation))?;
    if let Some(failure) = reply.errors.first() {
        return Err(error::api(&failure.code, operation, had_cursor, wait));
    }
    Ok(reply.data)
}

fn render_html(fragment: &str) -> Result<html_text::PlainText, ProviderError> {
    html_text::to_plain_text(fragment).map_err(|_| error::response_too_large())
}

fn one_page<T>(mut pages: Vec<T>, operation: Operation) -> Result<T, ProviderError> {
    if pages.len() != 1 {
        return Err(error::malformed(operation));
    }
    pages.pop().ok_or_else(|| error::malformed(operation))
}

fn positive(value: Option<u64>, operation: Operation) -> Result<u64, ProviderError> {
    value
        .filter(|value| *value > 0)
        .ok_or_else(|| error::malformed(operation))
}

fn upstream_title(title: String, operation: Operation) -> Result<String, ProviderError> {
    if !input::valid_title(&title) {
        return Err(error::malformed(operation));
    }
    Ok(title)
}

fn validate_wikidata(value: Option<String>) -> Result<Option<String>, ProviderError> {
    if let Some(value) = &value
        && (value.len() < 2
            || value.len() > 32
            || !value.starts_with('Q')
            || !value[1..].bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(error::upstream_error());
    }
    Ok(value)
}

fn collect_redirects(
    normalized: Vec<TitleChange>,
    converted: Vec<TitleChange>,
    redirects: Vec<TitleChange>,
    operation: Operation,
) -> Result<(Vec<Redirect>, bool), ProviderError> {
    let mut output = Vec::new();
    let mut seen = HashSet::new();
    let mut truncated = false;
    for change in normalized.into_iter().chain(converted).chain(redirects) {
        let from = upstream_title(change.from, operation)?;
        let to = upstream_title(change.to, operation)?;
        if from == to || !seen.insert((from.clone(), to.clone())) {
            continue;
        }
        if output.len() == MAX_REDIRECTS {
            truncated = true;
            continue;
        }
        output.push(Redirect { from, to });
    }
    Ok((output, truncated))
}

fn validate_anchor(anchor: &str, operation: Operation) -> Result<(), ProviderError> {
    if anchor.is_empty() || anchor.len() > MAX_ANCHOR_BYTES || anchor.chars().any(char::is_control)
    {
        return Err(error::malformed(operation));
    }
    Ok(())
}

fn decode_heading(line: &str, operation: Operation) -> Result<(String, bool), ProviderError> {
    let rendered = render_html(line)?;
    let heading = budget::compact_plain_text(&rendered.text);
    if heading.is_empty()
        || heading.chars().count() > MAX_HEADING_CHARACTERS
        || heading.len() > MAX_HEADING_BYTES
    {
        return Err(error::malformed(operation));
    }
    Ok((heading, rendered.truncated))
}

fn project_outline_section(
    section: RawSection,
    operation: Operation,
) -> Result<(OutlineSection, bool), ProviderError> {
    if !valid_section_index(&section.index)
        || section.number.is_empty()
        || section.number.len() > 64
        || section.number.chars().any(char::is_control)
    {
        return Err(error::malformed(operation));
    }
    validate_anchor(&section.anchor, operation)?;
    let level = section
        .level
        .parse::<u8>()
        .ok()
        .filter(|level| (1..=6).contains(level))
        .ok_or_else(|| error::malformed(operation))?;
    let rendered = render_html(&section.line)?;
    let heading = budget::compact_plain_text(&rendered.text);
    if heading.is_empty() {
        return Err(error::malformed(operation));
    }
    let (title, title_truncated) =
        budget::truncate_text(&heading, MAX_HEADING_CHARACTERS, MAX_HEADING_BYTES);
    let truncated = rendered.truncated || title_truncated;
    Ok((
        OutlineSection {
            index: section.index,
            number: section.number,
            level,
            title,
            anchor: section.anchor,
        },
        truncated,
    ))
}

fn valid_section_index(index: &str) -> bool {
    !index.is_empty()
        && index.len() <= 32
        && !index
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
}

fn page_url(base: &Base, title: &str, anchor: Option<&str>) -> Result<String, ProviderError> {
    let title = title.replace(' ', "_");
    let mut url = base
        .join(&format!(
            "/w/index.php?title={}",
            percent_encode_component(&title)
        ))
        .map_err(|_| error::invalid_request())?;
    if let Some(anchor) = anchor {
        url.push('#');
        url.push_str(&percent_encode_component(anchor));
    }
    Ok(url)
}

fn percent_encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn shrink_search_to_fit(output: &mut SearchOutput) -> Result<(), ProviderError> {
    while !budget::projected_fits(output) {
        let serialized = budget::serialized_len(output)?;
        let Some(result) = output
            .results
            .iter_mut()
            .max_by_key(|result| result.snippet.len())
            .filter(|result| !result.snippet.is_empty())
        else {
            return Err(error::response_too_large());
        };
        let target = budget::next_text_target(result.snippet.len(), serialized);
        budget::truncate_bytes_in_place(&mut result.snippet, target);
    }
    Ok(())
}

fn shrink_page_to_fit(output: &mut PageOutput) -> Result<(), ProviderError> {
    while !budget::projected_fits(output) {
        // Preserve the compact answer before a long redirect/normalization chain.
        if output.redirects.pop().is_some() {
            output.truncated = true;
            continue;
        }
        if output.lead.is_empty() {
            return Err(error::response_too_large());
        }
        let serialized = budget::serialized_len(output)?;
        let target = budget::next_text_target(output.lead.len(), serialized);
        budget::truncate_bytes_in_place(&mut output.lead, target);
        output.truncated = true;
    }
    Ok(())
}

fn shrink_section_to_fit<T: Serialize>(
    output: &mut T,
    section: fn(&mut T) -> &mut SectionPart,
) -> Result<(), ProviderError> {
    while !budget::projected_fits(output) {
        if section(output).text.is_empty() {
            return Err(error::response_too_large());
        }
        let serialized = budget::serialized_len(output)?;
        let section = section(output);
        let target = budget::next_text_target(section.text.len(), serialized);
        budget::truncate_bytes_in_place(&mut section.text, target);
        section.truncated = true;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    #[serde(default)]
    errors: Vec<ApiFailure>,
    #[serde(flatten)]
    data: T,
}

#[derive(Debug, Deserialize)]
struct ApiFailure {
    code: String,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    query: Option<SearchQuery>,
    #[serde(rename = "continue", default)]
    continuation: Option<Continuation>,
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    searchinfo: SearchInfo,
    search: Vec<RawSearchResult>,
}

#[derive(Debug, Deserialize)]
struct SearchInfo {
    totalhits: u64,
}

#[derive(Debug, Deserialize)]
struct RawSearchResult {
    ns: i32,
    title: String,
    pageid: u64,
    wordcount: u64,
    snippet: String,
    timestamp: String,
}

#[derive(Debug, Deserialize)]
struct PageResponse {
    #[serde(default)]
    query: Option<PageQuery>,
}

#[derive(Debug, Deserialize)]
struct PageQuery {
    #[serde(default)]
    normalized: Vec<TitleChange>,
    #[serde(default)]
    converted: Vec<TitleChange>,
    #[serde(default)]
    redirects: Vec<TitleChange>,
    pages: Vec<RawPage>,
}

#[derive(Debug, Deserialize)]
struct TitleChange {
    from: String,
    to: String,
}

#[derive(Debug, Default, Deserialize)]
struct RawPageProps {
    #[serde(default)]
    wikibase_item: Option<String>,
    #[serde(default)]
    disambiguation: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawPage {
    #[serde(default)]
    pageid: Option<u64>,
    #[serde(default)]
    ns: Option<i32>,
    title: String,
    #[serde(default)]
    missing: bool,
    #[serde(default)]
    invalid: bool,
    #[serde(default)]
    lastrevid: Option<u64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    extract: Option<String>,
    #[serde(default)]
    pageprops: RawPageProps,
}

#[derive(Debug, Deserialize)]
struct ResolveResponse {
    #[serde(default)]
    query: Option<ResolveQuery>,
}

#[derive(Debug, Deserialize)]
struct ResolveQuery {
    pages: Vec<RawResolvedPage>,
}

#[derive(Debug, Deserialize)]
struct RawResolvedPage {
    #[serde(default)]
    pageid: Option<u64>,
    #[serde(default)]
    ns: Option<i32>,
    title: String,
    #[serde(default)]
    missing: bool,
    #[serde(default)]
    invalid: bool,
    #[serde(default)]
    lastrevid: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct OutlineResponse {
    #[serde(default)]
    parse: Option<RawOutline>,
}

#[derive(Debug, Deserialize)]
struct RawOutline {
    title: String,
    pageid: u64,
    revid: u64,
    sections: Vec<RawSection>,
}

#[derive(Debug, Deserialize)]
struct RawSection {
    level: String,
    line: String,
    number: String,
    index: String,
    anchor: String,
}

struct ResolvedOutline {
    title: String,
    page_id: u64,
    revision_id: u64,
    sections: Vec<RawSection>,
}

#[derive(Debug, Deserialize)]
struct SectionResponse {
    #[serde(default)]
    parse: Option<RawParsedSection>,
}

#[derive(Debug, Deserialize)]
struct RawParsedSection {
    title: String,
    pageid: u64,
    revid: u64,
    text: String,
}

#[derive(Debug, Deserialize)]
struct LinksResponse {
    #[serde(default)]
    query: Option<LinksQuery>,
    #[serde(rename = "continue", default)]
    continuation: Option<Continuation>,
}

#[derive(Debug, Deserialize)]
struct LinksQuery {
    pages: Vec<RawLinksPage>,
}

#[derive(Debug, Deserialize)]
struct RawLinksPage {
    #[serde(default)]
    pageid: Option<u64>,
    #[serde(default)]
    ns: Option<i32>,
    title: String,
    #[serde(default)]
    missing: bool,
    #[serde(default)]
    invalid: bool,
    #[serde(default)]
    links: Option<Vec<RawLink>>,
}

#[derive(Debug, Deserialize)]
struct RawLink {
    ns: i32,
    title: String,
}

#[derive(Debug, Serialize)]
struct SearchOutput {
    results: Vec<SearchResult>,
    total_hits: u64,
    next_cursor: Option<String>,
    pagination_capped: bool,
}

#[derive(Debug, Serialize)]
struct SearchResult {
    page_id: u64,
    title: String,
    snippet: String,
    word_count: u64,
    modified: String,
}

#[derive(Debug, Serialize)]
struct PageOutput {
    requested_title: String,
    title: String,
    page_id: u64,
    revision_id: u64,
    description: Option<String>,
    lead: String,
    url: String,
    wikidata_id: Option<String>,
    is_disambiguation: bool,
    redirects: Vec<Redirect>,
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct Redirect {
    from: String,
    to: String,
}

#[derive(Debug, Serialize)]
struct OutlineOutput {
    title: String,
    page_id: u64,
    revision_id: u64,
    sections: Vec<OutlineSection>,
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct OutlineSection {
    index: String,
    number: String,
    level: u8,
    title: String,
    anchor: String,
}

#[derive(Debug, Serialize)]
struct SectionOutput {
    title: String,
    page_id: u64,
    revision_id: u64,
    #[serde(flatten)]
    section: SectionPart,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SectionsOutput<'a> {
    title: String,
    page_id: u64,
    revision_id: u64,
    sections: Vec<SectionPart>,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped: Option<&'a str>,
}

#[derive(Debug, Serialize)]
struct SectionPart {
    index: String,
    heading: String,
    text: String,
    url: String,
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct LinksOutput {
    title: String,
    page_id: u64,
    links: Vec<Link>,
    next_cursor: Option<String>,
    pagination_capped: bool,
}

#[derive(Debug, Serialize)]
struct Link {
    title: String,
}

#[cfg(test)]
mod tests {
    use dekopon_provider_sdk::provider::{
        self, Header, HttpError, HttpErrorCode, Request, Response,
    };
    use serde_json::{Value, json};

    use crate::{
        budget::{MAX_PROJECTED_OUTPUT_BYTES, MAX_SDK_ENVELOPE_BYTES},
        cursor::{Continuation, ToolKind},
        input::{DEFAULT_PAGE_CHARS, MAX_PAGE_CHARS},
        invoke_with,
        testutil::capability,
    };

    use super::{Link, LinksOutput, render_html};

    fn fixture(name: &str) -> Vec<u8> {
        let text = match name {
            "search-page-1" => include_str!("../tests/fixtures/search-page-1.json"),
            "search-empty" => include_str!("../tests/fixtures/search-empty.json"),
            "page-redirect" => include_str!("../tests/fixtures/page-redirect.json"),
            "page-normalized" => include_str!("../tests/fixtures/page-normalized.json"),
            "page-disambiguation" => {
                include_str!("../tests/fixtures/page-disambiguation.json")
            }
            "page-missing" => include_str!("../tests/fixtures/page-missing.json"),
            "outline-resolve" => include_str!("../tests/fixtures/outline-resolve.json"),
            "outline" => include_str!("../tests/fixtures/outline.json"),
            "section" => include_str!("../tests/fixtures/section.json"),
            "links-page-1" => include_str!("../tests/fixtures/links-page-1.json"),
            _ => panic!("unknown fixture"),
        };
        text.as_bytes().to_vec()
    }

    fn response(body: Vec<u8>) -> Result<Response, HttpError> {
        Ok(Response {
            status: 200,
            headers: Vec::new(),
            body,
        })
    }

    #[test]
    fn search_uses_exact_encoded_get_and_projects_a_cursor() {
        let output = invoke_with(
            &capability("wikipedia_search"),
            json!({"query": "Ada & café", "limit": 2}),
            |request| {
                assert_standard_request(&request);
                assert_eq!(
                    request.uri,
                    "https://en.wikipedia.org/w/api.php?action=query&format=json&formatversion=2&errorformat=plaintext&maxlag=5&list=search&srnamespace=0&srprop=snippet%7Cwordcount%7Ctimestamp&srlimit=2&srsearch=Ada+%26+caf%C3%A9"
                );
                response(fixture("search-page-1"))
            },
        )
        .expect("search succeeds");
        assert_eq!(output["results"][0]["title"], "Ada Lovelace");
        assert_eq!(
            output["results"][0]["snippet"],
            "Ada Lovelace was a mathematician & writer."
        );
        let cursor = output["next_cursor"].as_str().expect("cursor").to_owned();
        let second = invoke_with(
            &capability("wikipedia_search"),
            json!({"query": "Ada & café", "limit": 2, "cursor": cursor}),
            |request| {
                assert!(request.uri.contains("continue=-%7C%7C"));
                assert!(request.uri.contains("sroffset=2"));
                response(fixture("search-empty"))
            },
        )
        .expect("second search page succeeds");
        assert!(second["next_cursor"].is_null());
        assert_eq!(second["pagination_capped"], false);
    }

    #[test]
    fn empty_search_is_a_success() {
        let output = invoke_with(
            &capability("wikipedia_search"),
            json!({"query": "nothing here"}),
            |_| response(fixture("search-empty")),
        )
        .expect("empty search succeeds");
        assert_eq!(
            output,
            json!({
                "results": [],
                "total_hits": 0,
                "next_cursor": null,
                "pagination_capped": false
            })
        );
    }

    #[test]
    fn page_preserves_requested_and_canonical_identity() {
        let output = invoke_with(
            &capability("wikipedia_page"),
            json!({"title": "NYC", "max_chars": 24}),
            |_| response(fixture("page-redirect")),
        )
        .expect("redirecting page succeeds");
        assert_eq!(output["requested_title"], "NYC");
        assert_eq!(output["title"], "New York City");
        assert_eq!(
            output["url"],
            "https://en.wikipedia.org/w/index.php?title=New_York_City"
        );
        assert_eq!(
            output["redirects"][0],
            json!({"from": "NYC", "to": "New York City"})
        );
        assert_eq!(output["wikidata_id"], "Q60");
        assert_eq!(output["truncated"], true);
    }

    #[test]
    fn normalization_and_redirects_are_reported_in_api_order() {
        let output = invoke_with(
            &capability("wikipedia_page"),
            json!({"title": "ada_lovelace"}),
            |_| response(fixture("page-normalized")),
        )
        .expect("normalized redirect succeeds");
        assert_eq!(output["requested_title"], "ada_lovelace");
        assert_eq!(output["title"], "Ada Lovelace");
        assert_eq!(
            output["redirects"],
            json!([
                {"from": "ada_lovelace", "to": "Ada lovelace"},
                {"from": "Ada lovelace", "to": "Ada Lovelace"}
            ])
        );
    }

    #[test]
    fn disambiguation_is_flagged_and_missing_is_not_guessed() {
        let output = invoke_with(
            &capability("wikipedia_page"),
            json!({"title": "Mercury"}),
            |_| response(fixture("page-disambiguation")),
        )
        .expect("disambiguation is a success");
        assert_eq!(output["is_disambiguation"], true);

        let error = invoke_with(
            &capability("wikipedia_page"),
            json!({"title": "Definitely Missing"}),
            |_| response(fixture("page-missing")),
        )
        .expect_err("missing page fails");
        assert_eq!(error.code(), "not_found");
    }

    #[test]
    fn outline_resolves_main_namespace_then_parses_the_pinned_revision() {
        let mut calls = 0;
        let output = invoke_with(
            &capability("wikipedia_outline"),
            json!({"title": "Ada Lovelace", "max_sections": 2}),
            |request| {
                calls += 1;
                match calls {
                    1 => {
                        assert!(request.uri.contains("action=query"));
                        assert!(request.uri.contains("prop=info"));
                        assert!(request.uri.contains("titles=Ada+Lovelace"));
                        response(fixture("outline-resolve"))
                    }
                    2 => {
                        assert!(request.uri.contains("action=parse"));
                        assert!(request.uri.contains("oldid=1370153024"));
                        assert!(request.uri.contains("prop=sections%7Crevid"));
                        response(fixture("outline"))
                    }
                    _ => panic!("unexpected request"),
                }
            },
        )
        .expect("outline succeeds");
        assert_eq!(calls, 2);
        assert_eq!(output["sections"].as_array().expect("array").len(), 2);
        assert_eq!(output["sections"][0]["index"], "1");
        assert_eq!(output["truncated"], true);
    }

    #[test]
    fn outline_rejects_non_main_namespace_and_missing_pages_before_parse() {
        for (page, expected) in [
            (
                json!({
                    "batchcomplete": true,
                    "query": {"pages": [{
                        "pageid": 123, "ns": 2, "title": "User:Example", "lastrevid": 456
                    }]}
                }),
                "not_found",
            ),
            (
                json!({"errors": [{"code": "missingtitle", "text": "not found", "module": "main"}]}),
                "not_found",
            ),
        ] {
            let mut calls = 0;
            let error = invoke_with(
                &capability("wikipedia_outline"),
                json!({"title": "User:Example"}),
                |_| {
                    calls += 1;
                    response(serde_json::to_vec(&page).expect("fixture serializes"))
                },
            )
            .expect_err("non-main or missing page fails");
            assert_eq!(calls, 1);
            assert_eq!(error.code(), expected);
        }

        let error = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Deleted Page", "section_index": "1"}),
            |_| {
                response(
                    br#"{"errors":[{"code":"missingtitle","text":"x","module":"main"}]}"#.to_vec(),
                )
            },
        )
        .expect_err("missing section page fails during resolution");
        assert_eq!(error.code(), "not_found");
    }

    #[test]
    fn section_resolves_then_fetches_the_revision_pinned_index() {
        let mut call = 0;
        let output = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": "1", "max_chars": 500}),
            |request| {
                assert_standard_request(&request);
                call += 1;
                match call {
                    1 => {
                        assert!(request.uri.contains("action=query"));
                        assert!(request.uri.contains("prop=info"));
                        response(fixture("outline-resolve"))
                    }
                    2 => {
                        assert!(request.uri.contains("action=parse"));
                        assert!(request.uri.contains("oldid=1370153024"));
                        assert!(request.uri.contains("prop=sections%7Crevid"));
                        response(fixture("outline"))
                    }
                    3 => {
                        assert!(request.uri.contains("oldid=1370153024"));
                        assert!(request.uri.contains("section=1"));
                        assert!(request.uri.contains("prop=text%7Crevid"));
                        response(fixture("section"))
                    }
                    _ => panic!("unexpected request"),
                }
            },
        )
        .expect("section succeeds");
        assert_eq!(call, 3);
        assert_eq!(output["heading"], "Biography");
        assert!(
            !output["text"]
                .as_str()
                .expect("text")
                .starts_with("Biography")
        );
        assert!(output["text"].as_str().expect("text").contains("Childhood"));
        assert_eq!(output["revision_id"], 1370153024_u64);
    }

    #[test]
    fn prefixed_section_preserves_requests_and_content_fragment() {
        let base = dekopon_provider_sdk::provider::endpoint::Base::parse(
            "https://fixture.example.test/prefix/",
        )
        .unwrap();
        let input = crate::input::parse_section(json!({"title":"Ada & café", "section_index":"1"}))
            .unwrap();
        let mut calls = 0;
        let output = super::section(input, &base, &mut |request| {
            calls += 1;
            let (query, name) = match calls {
                1 => ("action=query&format=json&formatversion=2&errorformat=plaintext&maxlag=5&prop=info&redirects=1&converttitles=1&titles=Ada+%26+caf%C3%A9", "outline-resolve"),
                2 => ("action=parse&format=json&formatversion=2&errorformat=plaintext&maxlag=5&oldid=1370153024&prop=sections%7Crevid", "outline"),
                3 => ("action=parse&format=json&formatversion=2&errorformat=plaintext&maxlag=5&oldid=1370153024&section=1&prop=text%7Crevid", "section"),
                _ => panic!("unexpected request"),
            };
            assert_eq!(request.uri, format!("https://fixture.example.test/prefix/w/api.php?{query}"));
            assert_eq!(request.method, "GET");
            response(fixture(name))
        }).unwrap();
        assert_eq!(calls, 3);
        assert_eq!(
            output["url"],
            "https://fixture.example.test/prefix/w/index.php?title=Ada_Lovelace#Biography"
        );
        assert_eq!(
            super::page_url(&base, "Café & tea?", Some("A & B")).unwrap(),
            "https://fixture.example.test/prefix/w/index.php?title=Caf%C3%A9_%26_tea%3F#A%20%26%20B"
        );
    }

    #[test]
    fn missing_section_stops_after_the_outline_and_guides_reselection() {
        let mut calls = 0;
        let error = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": "999"}),
            |_| {
                calls += 1;
                match calls {
                    1 => response(fixture("outline-resolve")),
                    2 => response(fixture("outline")),
                    _ => panic!("unexpected request"),
                }
            },
        )
        .expect_err("unknown outline index fails");
        assert_eq!(calls, 2);
        assert_eq!(error.code(), "no_such_section");
        assert!(error.message().contains("`wikipedia outline`"));
    }

    #[test]
    fn one_index_and_outline_outputs_are_unchanged_byte_for_byte() {
        let mut calls = 0;
        let section = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": "1"}),
            |_| {
                calls += 1;
                response(fixture(
                    ["outline-resolve", "outline", "section"][calls - 1],
                ))
            },
        )
        .expect("section succeeds");
        assert_eq!(
            serde_json::to_string(&section).expect("serializes"),
            r#"{"title":"Ada Lovelace","page_id":974,"revision_id":1370153024,"index":"1","heading":"Biography","text":"Childhood\nAda was privately educated.","url":"https://en.wikipedia.org/w/index.php?title=Ada_Lovelace#Biography","truncated":false}"#
        );

        let mut calls = 0;
        let one_element = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": ["1"]}),
            |_| {
                calls += 1;
                response(fixture(
                    ["outline-resolve", "outline", "section"][calls - 1],
                ))
            },
        )
        .expect("a one-element list succeeds");
        assert_eq!(one_element, section);

        let mut calls = 0;
        let outline = invoke_with(
            &capability("wikipedia_outline"),
            json!({"title": "Ada Lovelace"}),
            |_| {
                calls += 1;
                response(fixture(["outline-resolve", "outline"][calls - 1]))
            },
        )
        .expect("outline succeeds");
        assert_eq!(
            serde_json::to_string(&outline).expect("serializes"),
            r#"{"title":"Ada Lovelace","page_id":974,"revision_id":1370153024,"sections":[{"index":"1","number":"1","level":2,"title":"Biography","anchor":"Biography"},{"index":"2","number":"1.1","level":3,"title":"Childhood","anchor":"Childhood"},{"index":"3","number":"1.2","level":3,"title":"Adult years","anchor":"Adult_years"}],"truncated":false}"#
        );
    }

    fn four_section_outline() -> Vec<u8> {
        serde_json::to_vec(&json!({"parse": {
            "title": "Ada Lovelace", "pageid": 974, "revid": 1370153024,
            "sections": (1..=4).map(|index| json!({
                "toclevel": 1, "level": "2", "line": format!("Part {index}"),
                "number": index.to_string(), "index": index.to_string(),
                "anchor": format!("Part_{index}")
            })).collect::<Vec<_>>()
        }}))
        .expect("fixture serializes")
    }

    fn section_body(text: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"parse": {
            "title": "Ada Lovelace", "pageid": 974, "revid": 1370153024,
            "text": format!("<div class=\"mw-parser-output\"><p>{text}</p></div>")
        }}))
        .expect("fixture serializes")
    }

    #[test]
    fn several_indexes_resolve_once_and_read_each_section_in_order_at_one_revision() {
        let mut uris = Vec::new();
        let output = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": ["3", "1", "2"]}),
            |request| {
                assert_standard_request(&request);
                uris.push(request.uri);
                match uris.len() {
                    1 => response(fixture("outline-resolve")),
                    2 => response(fixture("outline")),
                    3..=5 => response(fixture("section")),
                    _ => panic!("unexpected request"),
                }
            },
        )
        .expect("three sections succeed");
        assert_eq!(uris.len(), 5);
        assert!(uris[0].contains("action=query") && uris[0].contains("prop=info"));
        assert!(
            uris[1].contains("action=parse&")
                && uris[1].contains("oldid=1370153024&prop=sections%7Crevid")
        );
        for (uri, index) in uris[2..].iter().zip(["3", "1", "2"]) {
            assert!(
                uri.ends_with(&format!(
                    "action=parse&format=json&formatversion=2&errorformat=plaintext&maxlag=5&oldid=1370153024&section={index}&prop=text%7Crevid"
                )),
                "{uri}"
            );
        }
        assert_eq!(output["title"], "Ada Lovelace");
        assert_eq!(output["pageId"], 974);
        assert_eq!(output["revisionId"], 1370153024_u64);
        assert!(output.get("stopped").is_none());
        assert_eq!(output["truncated"], false);
        assert!(output.get("index").is_none() && output.get("heading").is_none());
        assert!(output.get("page_id").is_none() && output.get("revision_id").is_none());
        let sections = output["sections"].as_array().expect("sections");
        let read: Vec<_> = sections
            .iter()
            .map(|section| (section["index"].clone(), section["heading"].clone()))
            .collect();
        assert_eq!(
            read,
            [
                (json!("3"), json!("Adult years")),
                (json!("1"), json!("Biography")),
                (json!("2"), json!("Childhood")),
            ]
        );
        for section in sections {
            assert!(section.get("title").is_none() && section.get("pageId").is_none());
            assert_eq!(section["truncated"], false);
        }
        assert_eq!(
            sections[0]["url"],
            "https://en.wikipedia.org/w/index.php?title=Ada_Lovelace#Adult_years"
        );
    }

    struct SectionReads {
        call: usize,
        fail_at: usize,
        text: String,
    }

    impl provider::Port for SectionReads {
        fn settings(&mut self) -> Option<String> {
            None
        }
        fn now_unix_millis(&mut self) -> u64 {
            unreachable!()
        }
        fn now_nanos(&mut self) -> u64 {
            unreachable!()
        }
        fn fill_random(&mut self, _: &mut [u8]) {
            unreachable!()
        }
        fn stream(
            &mut self,
            _: provider::StreamedRequest<'_>,
        ) -> Result<provider::StreamedResponse, HttpError> {
            unreachable!()
        }

        fn send(&mut self, request: Request) -> Result<Response, HttpError> {
            self.call += 1;
            match self.call {
                1 => response(fixture("outline-resolve")),
                2 => response(four_section_outline()),
                call => {
                    let index = call - 2;
                    assert!(request.uri.contains(&format!("&section={index}&")));
                    assert!(index <= self.fail_at, "read past the failed index");
                    if index == self.fail_at {
                        Ok(with_wait(429, "30", b"private body".to_vec()))
                    } else {
                        response(section_body(&self.text))
                    }
                }
            }
        }
    }

    #[derive(Default, Clone)]
    struct Capture(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn section_failure_preserves_bounded_stdout_and_fails_on_stderr() {
        let reason = "Wikipedia rate-limited the request; try again after 30 seconds";
        // Two 6,800-byte sections fit until the failure message is added.
        for (fail_at, length, kept) in [(1, 10, 0), (3, 10, 2), (3, 6_800, 1)] {
            let port = SectionReads {
                call: 0,
                fail_at,
                text: "x".repeat(length),
            };
            let stdout = Capture::default();
            let exit = provider::with_port(port, || {
                provider::invoke_native::<crate::MediaWiki>(
                    crate::SECTION,
                    r#"{"title":"Example","section_index":["1","2","3","4"],"max_chars":8000}"#,
                    provider::NativeStdio {
                        stdin: None,
                        stdout: Box::new(stdout.clone()),
                    },
                )
            });
            let bytes = stdout.0.borrow();
            assert_eq!(exit.status, 75, "{}", exit.stderr);
            if fail_at == 1 {
                assert!(bytes.is_empty());
                assert_eq!(exit.stderr, format!("{reason}\n"));
                continue;
            }
            let stopped = format!("section {fail_at} wasn't read: {reason}");
            assert_eq!(exit.stderr, format!("{stopped}\n"));
            let json = bytes.strip_suffix(b"\n").expect("one JSON line");
            assert!(json.len() <= MAX_PROJECTED_OUTPUT_BYTES);
            let output: Value = serde_json::from_slice(json).unwrap();
            assert_eq!(output["truncated"], true);
            assert_eq!(output["stopped"], stopped);
            let sections = output["sections"].as_array().unwrap();
            assert_eq!(sections.len(), kept);
            for (i, section) in sections.iter().enumerate() {
                assert_eq!(section["index"], (i + 1).to_string());
                assert_eq!(section["text"], "x".repeat(length));
            }
        }
    }

    #[test]
    fn the_first_section_past_the_output_limit_is_dropped_with_every_later_index_unread() {
        let long = "word ".repeat(1_000);
        let mut calls = 0;
        let output = invoke_with(
            &capability("wikipedia_section"),
            json!({
                "title": "Ada Lovelace",
                "section_index": ["1", "2", "3", "4"],
                "max_chars": 8_000
            }),
            |request| {
                calls += 1;
                match calls {
                    1 => response(fixture("outline-resolve")),
                    2 => response(four_section_outline()),
                    3..=5 => {
                        assert!(request.uri.contains(&format!("&section={}&", calls - 2)));
                        response(section_body(&long))
                    }
                    _ => panic!("the fourth index must not be read"),
                }
            },
        )
        .expect("the sections that fit are returned");
        assert_eq!(calls, 5);
        assert!(output.get("stopped").is_none());
        assert_eq!(output["truncated"], true);
        let sections = output["sections"].as_array().expect("sections");
        let indexes: Vec<_> = sections.iter().map(|section| &section["index"]).collect();
        assert_eq!(indexes, [&json!("1"), &json!("2")]);
        for section in sections {
            assert_eq!(section["truncated"], false);
            assert_eq!(section["text"].as_str().expect("text").len(), 4_999);
        }
        let bytes = serde_json::to_vec(&output).expect("serializes").len();
        assert!(
            bytes <= crate::budget::MAX_PROJECTED_OUTPUT_BYTES,
            "{bytes}"
        );
    }

    #[test]
    fn a_first_section_that_overflows_alone_shrinks_and_fills_the_output() {
        let wide = "😀".repeat(8_000);
        let mut calls = 0;
        let output = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": ["1", "2"], "max_chars": 8_000}),
            |_| {
                calls += 1;
                match calls {
                    1 => response(fixture("outline-resolve")),
                    2 => response(fixture("outline")),
                    3 => response(section_body(&wide)),
                    _ => panic!("nothing fits after a shrunken first section"),
                }
            },
        )
        .expect("the shrunken first section is returned");
        assert_eq!(calls, 3);
        assert_eq!(output["truncated"], true);
        let sections = output["sections"].as_array().expect("sections");
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0]["index"], "1");
        assert_eq!(sections[0]["truncated"], true);
        let bytes = serde_json::to_vec(&output).expect("serializes").len();
        assert!(
            bytes <= crate::budget::MAX_PROJECTED_OUTPUT_BYTES,
            "{bytes}"
        );
    }

    #[test]
    fn repeated_unknown_and_too_many_indexes_fail_before_any_section_request() {
        let error = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": ["1", "2", "1"]}),
            |_| panic!("a repeated index must not call HTTP"),
        )
        .expect_err("a repeated index fails");
        assert_eq!(error.code(), "no_such_section");

        let mut calls = 0;
        let error = invoke_with(
            &capability("wikipedia_section"),
            json!({"title": "Ada Lovelace", "section_index": ["1", "999"]}),
            |_| {
                calls += 1;
                match calls {
                    1 => response(fixture("outline-resolve")),
                    2 => response(fixture("outline")),
                    _ => panic!("an unknown index must stop before any section request"),
                }
            },
        )
        .expect_err("an unknown index fails the whole call");
        assert_eq!(calls, 2);
        assert_eq!(error.code(), "no_such_section");

        let eleven: Vec<String> = (1..=11).map(|index| index.to_string()).collect();
        for indexes in [eleven, Vec::new()] {
            let error = invoke_with(
                &capability("wikipedia_section"),
                json!({"title": "Ada Lovelace", "section_index": indexes}),
                |_| panic!("an index count outside 1 to 10 must not call HTTP"),
            )
            .expect_err("index count fails");
            assert_eq!(error.code(), "invalid_input");
        }
    }

    #[test]
    fn links_replay_both_continuation_fields() {
        let first = invoke_with(
            &capability("wikipedia_links"),
            json!({"title": "Ada Lovelace", "limit": 2}),
            |_| response(fixture("links-page-1")),
        )
        .expect("first page succeeds");
        let cursor = first["next_cursor"].as_str().expect("cursor").to_owned();
        assert_eq!(first["links"].as_array().expect("links").len(), 2);
        assert_eq!(first["pagination_capped"], false);

        let _second = invoke_with(
            &capability("wikipedia_links"),
            json!({"title": "Ada Lovelace", "limit": 2, "cursor": cursor}),
            |request| {
                assert!(request.uri.contains("continue=%7C%7C"));
                assert!(
                    request
                        .uri
                        .contains("plcontinue=974%7C0%7CA_Prince_of_Lovers")
                );
                response(
                    serde_json::to_vec(&json!({
                        "batchcomplete": true,
                        "query": {"pages": [{
                            "pageid": 974, "ns": 0, "title": "Ada Lovelace",
                            "links": [{"ns": 0, "title": "Analytical Engine"}]
                        }]}
                    }))
                    .expect("fixture serializes"),
                )
            },
        )
        .expect("second page succeeds");
    }

    #[test]
    fn pagination_depth_cap_is_explicit_not_false_exhaustion() {
        let continuation = Continuation {
            generic: Some("-||".to_owned()),
            sroffset: Some(2),
            ..Continuation::default()
        };
        let mut cursor = None;
        for depth in 0..10 {
            cursor = crate::cursor::encode_next(
                Some(continuation.clone()),
                ToolKind::Search,
                "https://en.wikipedia.org",
                "Ada & café",
                2,
                depth,
            )
            .expect("cursor encodes")
            .cursor;
        }
        let output = invoke_with(
            &capability("wikipedia_search"),
            json!({
                "query": "Ada & café",
                "limit": 2,
                "cursor": cursor.expect("depth-ten cursor")
            }),
            |_| response(fixture("search-page-1")),
        )
        .expect("capped page succeeds");
        assert!(output["next_cursor"].is_null());
        assert_eq!(output["pagination_capped"], true);
    }

    #[test]
    fn twenty_links_fit_the_projection_with_worst_case_json_escaping_and_cursor() {
        let escaped_title = "\\".repeat(255);
        let output = LinksOutput {
            title: escaped_title.clone(),
            page_id: u64::MAX,
            links: (0..20)
                .map(|index| Link {
                    title: format!("{index:02}{}", "\\".repeat(253)),
                })
                .collect(),
            next_cursor: Some("x".repeat(2_048)),
            pagination_capped: false,
        };
        let length = crate::budget::serialized_len(&output).expect("projection serializes");
        assert_eq!(length, 13_074);
        let value = crate::budget::finish(&output).expect("worst-case links fit the SDK envelope");
        assert_eq!(
            crate::budget::serialized_len(&value).expect("output serializes"),
            13_074
        );
    }

    #[test]
    fn excessive_html_depth_maps_to_a_structured_provider_error() {
        let fragment = format!("{}text{}", "<div>".repeat(300), "</div>".repeat(300));
        let error = render_html(&fragment).expect_err("deep DOM is rejected");
        assert_eq!(error.code(), "response_too_large");
    }

    #[test]
    fn errors_cover_transport_status_api_json_and_body_bounds() {
        let input = json!({"title": "Ada Lovelace"});
        let transport = invoke_with(&capability("wikipedia_page"), input.clone(), |_| {
            Err(HttpError {
                code: HttpErrorCode::Timeout,
                message: "secret transport detail".to_owned(),
            })
        })
        .expect_err("timeout fails");
        assert_eq!(transport.code(), "timeout");
        assert!(!transport.message().contains("secret"));

        let later = "Wikipedia rate-limited the request; try again later";
        for (status, wait, expected) in [
            (
                429,
                "30",
                "Wikipedia rate-limited the request; try again after 30 seconds",
            ),
            (
                503,
                "30",
                "Wikipedia is unavailable (503); try again after 30 seconds",
            ),
            (503, "2.5", "Wikipedia answered 503; try again later"),
            (429, "+3", later),
            (429, "private", later),
            (429, "18446744073709551616", later),
        ] {
            let error = invoke_with(&capability("wikipedia_page"), input.clone(), |_| {
                Ok(with_wait(status, wait, b"private body".to_vec()))
            })
            .expect_err("status fails");
            assert_eq!(error.message(), expected);
        }

        let malformed = invoke_with(&capability("wikipedia_outline"), input.clone(), |_| {
            response(b"not json".to_vec())
        })
        .expect_err("malformed JSON fails");
        assert_eq!(malformed.code(), "parse_failed");

        let maxlag = invoke_with(&capability("wikipedia_page"), input.clone(), |_| {
            response(
                br#"{"errors":[{"code":"maxlag","text":"private detail","module":"main"}]}"#
                    .to_vec(),
            )
        })
        .expect_err("API maxlag fails");
        assert_eq!(
            maxlag.message(),
            "Wikipedia is busy (maxlag); try again later"
        );

        let oversized = invoke_with(&capability("wikipedia_page"), input, |_| {
            response(vec![b'x'; 1024 * 1024 + 1])
        })
        .expect_err("oversized body fails");
        assert_eq!(oversized.code(), "response_too_large");
    }

    fn with_wait(status: u16, wait: &str, body: Vec<u8>) -> Response {
        Response {
            status,
            headers: vec![
                Header::text("X-Detail", "private").unwrap(),
                Header::text("Retry-After", wait).unwrap(),
            ],
            body,
        }
    }

    #[test]
    fn the_live_errors_array_is_classified_for_every_verb() {
        let maxlag = br#"{"errors":[{"code":"maxlag","text":"private detail","info":"private info","module":"main"}]}"#;
        for (name, input) in [
            ("wikipedia_page", json!({"title": "Ada Lovelace"})),
            ("wikipedia_search", json!({"query": "ada"})),
            ("wikipedia_links", json!({"title": "Ada Lovelace"})),
            ("wikipedia_outline", json!({"title": "Ada Lovelace"})),
            (
                "wikipedia_section",
                json!({"title":"Example", "section_index":"1"}),
            ),
        ] {
            let error = invoke_with(&capability(name), input, |_| {
                Ok(with_wait(200, "30", maxlag.to_vec()))
            })
            .expect_err("lagged replica fails");
            assert_eq!(
                error.message(),
                "Wikipedia is busy (maxlag); try again after 30 seconds",
                "{name}"
            );
        }

        let busy = br#"{"errors":[{"code":"cirrussearch-too-busy-error","text":"busy","module":"query+search"}]}"#;
        let error = invoke_with(
            &capability("wikipedia_search"),
            json!({"query": "ada"}),
            |_| response(busy.to_vec()),
        )
        .expect_err("busy search fails");
        assert_eq!(error.code(), "rate_limited");
    }

    #[test]
    fn outline_skips_headings_without_a_selectable_index() {
        let mut calls = 0;
        let output = invoke_with(
            &capability("wikipedia_outline"),
            json!({"title": "Ada Lovelace"}),
            |_| {
                calls += 1;
                match calls {
                    1 => response(fixture("outline-resolve")),
                    2 => response(
                        br#"{"parse":{"title":"Ada Lovelace","pageid":974,"revid":1370153024,"sections":[{"toclevel":1,"level":"2","line":"Welcome","number":"1","index":"","anchor":"Welcome"},{"toclevel":1,"level":"2","line":"Biography","number":"2","index":"1","anchor":"Biography"}]}}"#
                            .to_vec(),
                    ),
                    _ => panic!("unexpected request"),
                }
            },
        )
        .expect("outline succeeds");
        let sections = output["sections"].as_array().expect("array");
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0]["index"], "1");
        assert_eq!(output["truncated"], false);
    }

    #[test]
    fn an_invalid_title_reported_by_wikipedia_is_invalid_title() {
        let invalid = br#"{"batchcomplete":true,"query":{"pages":[{"title":"A[b]","invalidreason":{"code":"title-invalid-characters","text":"bad"},"invalid":true}]}}"#;
        for name in ["wikipedia_page", "wikipedia_outline", "wikipedia_links"] {
            let error = invoke_with(&capability(name), json!({"title": "A[b]"}), |_| {
                response(invalid.to_vec())
            })
            .expect_err("invalid title fails");
            assert_eq!(error.code(), "invalid_title", "{name}");
        }
    }

    fn assert_standard_request(request: &Request) {
        assert_eq!(request.method, "GET");
        assert!(request.body.is_empty());
        assert!(
            request
                .uri
                .starts_with("https://en.wikipedia.org/w/api.php?")
        );
        assert!(!request.uri.contains('@'));
        assert!(request.headers.iter().any(|header| {
            header.name.eq_ignore_ascii_case("accept") && header.value == b"application/json"
        }));
        assert!(request.headers.iter().any(|header| {
            header.name.eq_ignore_ascii_case("user-agent")
                && header.value
                    == b"dekopon-provider-mediawiki/0.1.0 (+https://github.com/dekopon-agents/dekopon-provider-mediawiki)"
        }));
        assert!(
            !request
                .headers
                .iter()
                .any(|header| header.name.eq_ignore_ascii_case("authorization"))
        );
    }

    #[test]
    fn unknown_and_invalid_calls_make_no_http_request() {
        let error = invoke_with(&capability("wikipedia_random"), json!({}), |_| {
            panic!("unknown capability must not call HTTP")
        })
        .expect_err("unknown capability fails");
        assert_eq!(error.code(), "invalid_input");

        let error = invoke_with(
            &capability("wikipedia_search"),
            json!({"query": "insource:secret"}),
            |_| panic!("invalid query must not call HTTP"),
        )
        .expect_err("invalid query fails");
        assert_eq!(error.code(), "invalid_query");
    }

    fn page_body(extract: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "batchcomplete": true,
            "query": {"pages": [{
                "pageid": 1, "ns": 0, "title": "Long Lead", "lastrevid": 2,
                "extract": extract, "pageprops": {}
            }]}
        }))
        .expect("fixture serializes")
    }

    /// A long introduction, about the size of India's, arrives whole at the ceiling in one
    /// request, while the default still stops at 900 characters and says so.
    #[test]
    fn a_long_lead_arrives_whole_at_the_ceiling_and_the_default_stays_short() {
        let sentence = "Ada Lovelace wrote the first published algorithm for a machine. ";
        let extract = sentence.repeat(5_000 / sentence.len() + 1);
        let lead = extract.trim_end();
        assert!(lead.chars().count() > 5_000);

        let mut calls = 0;
        let output = invoke_with(
            &capability("wikipedia_page"),
            json!({"title": "Long Lead", "max_chars": MAX_PAGE_CHARS}),
            |_| {
                calls += 1;
                response(page_body(&extract))
            },
        )
        .expect("a long lead fits");
        assert_eq!(calls, 1);
        assert_eq!(output["lead"], lead);
        assert_eq!(output["truncated"], false);

        let output = invoke_with(
            &capability("wikipedia_page"),
            json!({"title": "Long Lead"}),
            |_| response(page_body(&extract)),
        )
        .expect("the default lead succeeds");
        let short = output["lead"].as_str().expect("lead");
        assert_eq!(short.chars().count(), DEFAULT_PAGE_CHARS);
        assert!(lead.starts_with(short));
        assert_eq!(output["truncated"], true);

        let error = invoke_with(
            &capability("wikipedia_page"),
            json!({"title": "Long Lead", "max_chars": MAX_PAGE_CHARS + 1}),
            |_| panic!("a lead past the ceiling must not call HTTP"),
        )
        .expect_err("one past the ceiling fails");
        assert_eq!(error.code(), "invalid_input");
    }

    /// At the ceiling, four-byte text and text that doubles when JSON-escaped both exceed the
    /// projection budget, so each is shortened to fit and marked truncated.
    #[test]
    fn worst_case_escaping_and_four_byte_text_stay_inside_the_sdk_envelope() {
        for extract in [
            "😀".repeat(MAX_PAGE_CHARS),
            "\\\"".repeat(MAX_PAGE_CHARS / 2),
            format!("{}{}", "😀".repeat(1_200), "\\\"".repeat(8_000)),
        ] {
            let body = page_body(&extract);
            let output = invoke_with(
                &capability("wikipedia_page"),
                json!({"title": "Long Lead", "max_chars": MAX_PAGE_CHARS}),
                |_| response(body.clone()),
            )
            .expect("bounded projection succeeds");
            let bytes = serde_json::to_vec(&output).expect("output serializes");
            assert!(bytes.len() <= MAX_PROJECTED_OUTPUT_BYTES, "{}", bytes.len());
            assert!(bytes.len() <= MAX_SDK_ENVELOPE_BYTES, "{}", bytes.len());
            assert_eq!(output["truncated"], true);
            assert!(!output["lead"].as_str().expect("lead").is_empty());
        }
    }

    #[test]
    fn response_helpers_do_not_require_content_type() {
        let value: Value = invoke_with(
            &capability("wikipedia_search"),
            json!({"query": "nothing"}),
            |_| response(fixture("search-empty")),
        )
        .expect("valid JSON is sufficient");
        assert_eq!(value["total_hits"], 0);
    }
}
