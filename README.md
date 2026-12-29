# dekopon-provider-mediawiki

A standalone WebAssembly component giving [Dekopon](https://github.com/dekopon-agents/dekopon) five bounded, read-only Wikipedia capabilities behind one command word, `wikipedia`.

The path is intentionally small and sequential:

1. `wikipedia search` (`mediawiki.search`) — find candidate titles;
2. `wikipedia page` (`mediawiki.page`) — read a compact canonical lead and identity;
3. `wikipedia outline` (`mediawiki.outline`) — choose a section index;
4. `wikipedia section` (`mediawiki.section`) — retrieve up to 10 of those sections, one per repeated `--section-index`, pinned to one revision;
5. `wikipedia links` (`mediawiki.links`) — paginate main-namespace links for controlled follow-up.

There is no generic API/URL tool, whole-article dump, HTML, wikitext, references, categories, backlinks, images, random-page operation, Wikidata expansion, write operation, or sixth capability.

## Install and broker configuration

The component grants nothing by itself: the broker's owner loads it, bounds it and permits it. The steps below add it to the [read-only starter](https://github.com/dekopon-agents/dekopon/tree/main/examples/native-readonly); run them in the directory `render.py` created. No key or credential is needed.

1. Download the component and check it:

   ```sh
   cd providers
   curl -fLO https://github.com/dekopon-agents/dekopon-provider-mediawiki/releases/download/v0.10.0/mediawiki-provider.wasm
   curl -fLO https://github.com/dekopon-agents/dekopon-provider-mediawiki/releases/download/v0.10.0/mediawiki-provider.wasm.sha256
   shasum -a 256 -c mediawiki-provider.wasm.sha256
   cd ..
   ```

   A broker that uses a provider set can name the same bytes as an image: `ghcr.io/dekopon-agents/provider-mediawiki@sha256:b019ecf12d5e4d9294ae82d03c230c28f264ecf99c8de4cc9e54afcb0dc0db66`.

2. In `broker.yaml`, add the component under the existing `providers:`:

   ```yaml
     - providers/mediawiki-provider.wasm
   ```

   and this entry under the existing `capabilities:`, keeping its indentation:

   ```yaml
     mediawiki:
       constraints:
         timeoutMs: 10000
         http:
           allowedHosts: [en.wikipedia.org]
           allowedMethods: [GET]
           maxRequests: 1
           maxRequestBytes: 16384
           maxResponseBytes: 1048576
           allowPlaintextLoopback: false
       capabilities:
         mediawiki.search: {}
         mediawiki.page: {}
         mediawiki.links: {}
         mediawiki.outline: {constraints: {http: {maxRequests: 2}}}
         mediawiki.section: {constraints: {http: {maxRequests: 12}}}
   ```

3. Append a permit to `policies.cedar`. This one lets the starter's principal, `you`, use all five capabilities through its agent, `starter`:

   ```cedar
   @id("starter-wikipedia")
   permit(principal == Dekopon::Principal::"you",
          action in Dekopon::Action::"mediawiki:read-only",
          resource == Dekopon::Provider::"mediawiki")
   when { context has via && context.via == "dekopon-gatewayd"
        && context has agent && context.agent == "starter" };
   ```

4. In `catalog.yaml`, the starter's `instructions` tell the agent that `probe upper` is its only command. Change them to say it can also run `wikipedia`, starting with `wikipedia --help`.

5. Run `dekopon-brokerd check broker.yaml`, then start the broker and gateway as the starter describes.

Authorization stays per capability: `wikipedia section …` authorizes as `mediawiki.section`. Its `maxRequests: 12` covers the title lookup, the section list and ten sections; a broker still at 3 serves only one index per call.

### Another wiki or language

The owner setting `providerSettings.mediawiki.baseUrl` selects one wiki/language at a time and defaults to `https://en.wikipedia.org`. Set it to `https://fr.wikipedia.org` to select French. Per-call `language` inputs and `--language` flags are removed without aliases. No model-facing input controls the API origin.

```yaml
providerSettings:
  mediawiki:
    baseUrl: https://fr.wikipedia.org
```

The SDK validates the base before any request: it must be an HTTP(S) URL without userinfo, query, or fragment. Settings use camelCase and reject unknown keys. Every API request appends `/w/api.php` with the existing form-encoded query. A base such as `https://wiki.example.test/prefix` therefore routes to `/prefix/w/api.php`, not `/{language}/w/api.php`.

Returned page and section links append `/w/index.php?title=…` (and a section fragment) to the same base, retaining its prefix. This uses MediaWiki's script URL instead of assuming a pretty-URL layout; the selected wiki or proxy must serve `w/index.php` alongside `w/api.php`. The provider does not discover custom script paths or remap links to another host. Content links remain output data and are never fetched.

The broker remains the destination-policy boundary. Its `allowedHosts` must name the selected host exactly—never `*.wikipedia.org`—and permit HTTPS/443 GET only for public Wikipedia, so change it together with `baseUrl`. Setting `baseUrl` grants no destination, plaintext-loopback, or credential authority. Do not configure credentials: the guest never sets `authorization`, and Wikipedia reads are public.

HTTP imports are linked only by the broker. Nothing else links them, so the component is inert outside a broker that supplies `dekopon:http/client`.

## Context safety

Inputs and outputs are bounded in native code, not only JSON Schema. Search returns at most 10 results; leads at most 8,000 characters; outlines at most 60 entries; each section at most 8,000 characters, and at most 10 sections per call; and links at most 20 entries from one API page. The 20-link cap is proven against 255-byte fully JSON-escaped titles plus a full 2 KiB cursor. Snippets and HTML-derived text are DOM-decoded plaintext with iterative node/depth limits. Math is projected from bounded TeX or formula alt text without fetching resources; an unavailable formula becomes `[formula omitted]` and marks truncation where the output supports it. Upstream bodies stop at 1 MiB, projected JSON stays below 14,000 bytes, and streamed stdout remains below 16,384 bytes, including four-byte Unicode and JSON escaping.

Pagination performs one API page per invocation and never drains continuation automatically. Opaque cursors are request-bound, at most 2 KiB, and stop after ten continuation depths. `pagination_capped: true` with `next_cursor: null` means Wikipedia still advertised another page but the provider depth cap stopped traversal; `false` with a null cursor means natural exhaustion. Cursors are deliberately **not** claimed to be authenticated or expiring: the current guest ABI supplies no host key or clock.

The component never waits or retries. Errors can include the HTTP status, a transport category such as `dns`, or a Wikipedia API code of up to 64 ASCII letters, digits, hyphens or underscores. Rate limits, `maxlag` and HTTP 503 with a numeric `Retry-After` exit with 75 and report the wait in seconds when available. A timeout exits with 124. Errors omit raw bodies, header values, API messages and transport diagnostics.

## The `wikipedia` command word

The component parses its own argv with clap. `--help`, `--version`, and every usage error render inside the guest and authorize nothing. A well-formed argv becomes a proposal for one capability, spelled as that capability's input: each flag is the kebab-case form of one snake_case field (`--max-chars 1200` proposes `"max_chars": 1200`), every field is sent with its default filled in, and the proposal takes the ordinary path — constraint set, Cedar, broker HTTP. An integer outside its ceiling is a usage error naming the flag; everything else is checked in `invoke`.

```console
$ wikipedia --help
Bounded, read-only Wikipedia lookups

Usage: wikipedia <COMMAND>

Commands:
  search   Start here: find page titles that match a phrase
  page     Read one page's compact lead, by an exact title from search
  outline  List one page's sections, each with an index for section
  section  Read up to 10 sections of a page, by indexes copied from outline
  links    List a page's article links, one bounded page at a time
  help     Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version

Start with search, read a lead with page, and go deeper with outline, then section:
  wikipedia search Ada Lovelace
  wikipedia page --title "Ada Lovelace"
  wikipedia outline --title "Ada Lovelace"
  wikipedia section --title "Ada Lovelace" --section-index 1 --section-index 2
```

`search` takes its phrase as operands, so quoting is optional. Every other verb takes `--title`, copied from an earlier result.

```sh
wikipedia search Ada Lovelace --limit 3
# {"results":[{"title":"Ada Lovelace",...}],"next_cursor":"CURSOR","pagination_capped":false}
wikipedia search Ada Lovelace --limit 3 --cursor CURSOR

wikipedia page --title "Ada Lovelace"
# {"title":"Ada Lovelace",...,"lead":...,"truncated":true}
wikipedia page --title "Ada Lovelace" --max-chars 8000
```

Outline, then section: copy a `sections[].index` from a fresh outline into `--section-index`, unchanged. It is a string on the wire, and `section` checks it against the page's current revision before reading that section from the same revision.

```sh
wikipedia outline --title "Ada Lovelace" --max-sections 20
# {"sections":[{"index":"1","title":"Biography",...}],...}
wikipedia section --title "Ada Lovelace" --section-index 1 --max-chars 3000
# {"title":"Ada Lovelace","page_id":974,"revision_id":...,"index":"1","heading":"Biography","text":...,"url":...,"truncated":false}
```

Repeat `--section-index` to read up to 10 sections in one call; several indexes travel as an array of strings. The call resolves the title and lists the sections once, then reads each index in the order given from that revision, so k sections cost 2 + k requests. A repeated or unknown index fails the whole call with `no-such-section` before any section is read. `--max-chars` applies to each section, and the output keeps its 14,000-byte limit: sections are added in order while they fit, the first that does not fit is dropped, later indexes are not read, and the top-level `truncated` is `true`, so ask again for the indexes that did not come back. A first section too large on its own is shortened instead and fills the output. Each section keeps its own `truncated` for shortened text.

If a later read fails, stdout still contains the sections that fit, with `truncated: true` and a `stopped` message naming the failed index and reason. The last section may be dropped to make room for `stopped`. The command prints the same message on stderr, exits with the failure status and skips later indexes. A failure on the first read leaves stdout empty. Successful calls omit `stopped`, even when the size limit cuts the list short.

```sh
wikipedia section --title "Ada Lovelace" --section-index 1 --section-index 2
# {"title":"Ada Lovelace","pageId":974,"revisionId":...,"sections":[{"index":"1","heading":"Biography",...},{"index":"2",...}],"truncated":false}
```

Links paginate like search:

```sh
wikipedia links --title "Ada Lovelace"
# {"links":[...],"next_cursor":"LINK_CURSOR","pagination_capped":false}
wikipedia links --title "Ada Lovelace" --cursor LINK_CURSOR
```

Keep the query or title, `--limit`, and owner-configured base identical when passing `next_cursor` to the next call. Cursors are bound to that base; obtain a new cursor after changing wikis.

Each verb's page:

```console
$ wikipedia search --help
Start here: find page titles that match a phrase

Usage: wikipedia search [OPTIONS] <QUERY>...

Arguments:
  <QUERY>...  What to look for; several words are joined with single spaces

Options:
      --limit <N>        Most titles to return, 1 to 10 [default: 5]
      --cursor <CURSOR>  The next_cursor of the previous identical search, unchanged
  -h, --help             Print help

$ wikipedia page --help
Read one page's compact lead, by an exact title from search

Usage: wikipedia page [OPTIONS] --title <TITLE>

Options:
      --title <TITLE>  The exact title, as search returned it
      --max-chars <N>  Most characters of lead text, 1 to 8000 [default: 900]
  -h, --help           Print help

When truncated is true, ask again with a larger --max-chars to read the rest of the lead.

$ wikipedia outline --help
List one page's sections, each with an index for section

Usage: wikipedia outline [OPTIONS] --title <TITLE>

Options:
      --title <TITLE>     The page's title, from search or page
      --max-sections <N>  Most sections to list, 1 to 60 [default: 30]
  -h, --help              Print help

$ wikipedia section --help
Read up to 10 sections of a page, by indexes copied from outline

Usage: wikipedia section [OPTIONS] --title <TITLE> --section-index <INDEX>

Options:
      --title <TITLE>          The title outline was run with
      --section-index <INDEX>  A sections[].index from outline, copied unchanged; repeat for up to 10 sections
      --max-chars <N>          Most characters of each section's text, 1 to 8000 [default: 3000]
  -h, --help                   Print help

Each call makes two lookups and one request per section read.
  wikipedia section --title Water --section-index 1 --section-index 2

A section's truncated flag means its text was shortened. For several indexes,
top-level truncated means some sections are missing. If a later read fails,
stopped names the index and reason. Check stdout even when the command fails.

$ wikipedia links --help
List a page's article links, one bounded page at a time

Usage: wikipedia links [OPTIONS] --title <TITLE>

Options:
      --title <TITLE>    The page whose article links to list
      --limit <N>        Most links to return, 1 to 20 [default: 20]
      --cursor <CURSOR>  The next_cursor of the previous identical links call, unchanged
  -h, --help             Print help
```

## Build and validate

The release toolchain and encoder are exact pins:

```console
rustup toolchain install 1.98.1 --profile minimal --component clippy --component rustfmt
rustup target add wasm32-unknown-unknown --toolchain 1.98.1
rustup run 1.98.1 cargo install wasm-tools --version 1.264.0 --locked
WASM_TOOLS_VERSION=1.264.0 ../provider-workflows/build.sh
DEKOPON_PROVIDER_COMPONENT="$PWD/mediawiki-provider.wasm" cargo test --locked --workspace
```

The shared [`dekopon-agents/provider-workflows`](https://github.com/dekopon-agents/provider-workflows) repository owns `build.sh` (checked out next to this repository) with the proven deterministic metadata normalization, source/Cargo/sysroot path remapping, and path scan; it uses the checkout's ordinary `target/` and never redirects Cargo to a shared build directory. The shared `ci / validate` gate runs formatting, clippy, `cargo deny`, and reproducibility from two independent checkouts; the shared release workflow builds, attests, and publishes on a `v*` tag.

The synthetic cassette `tests/cassettes/mediawiki/0001-GET-w-api-search.json` is authored from the existing `search-page-1.json` scripted response, not captured traffic. Its native replay asserts the exact prefixed URI and headers; real-component tests verify settings delivery and broker HTTP enforcement.

## Manual broker smoke checklist

After installing the built component under a constrained `dekopon-brokerd`, verify English and German search in separate owner configurations; `Ada Lovelace`; redirects through `NYC`; disambiguation through `Mercury`; a deliberately missing title; outline → copied section index; and two links pages using the returned cursor. Record actual evidence in [`AUTHORING.md`](AUTHORING.md); none is claimed before it is run.

## Design notes

Implementation and reusable provider-design lessons are in [`docs/provider-authoring-experience.md`](docs/provider-authoring-experience.md). The from-scratch chronological record is [`AUTHORING.md`](AUTHORING.md).

## License

MIT or Apache-2.0, at your option.
