# Wikipedia for Dekopon

Gives a [Dekopon](https://github.com/dekopon-agents/dekopon) agent one command, `wikipedia`: find a
page, read its introduction, list its sections and links, and read the sections it picks. It only
reads, and needs no account or key. It works with other MediaWiki sites too.

## Install

These steps add it to Dekopon's [starter](https://github.com/dekopon-agents/dekopon#try-it). Run them in
the directory `render.py` made.

1. Download the plugin and check it.

   ```sh
   cd providers
   base=https://github.com/dekopon-agents/dekopon-provider-mediawiki/releases/latest/download
   curl -fsSLO "$base/mediawiki-provider.wasm"
   curl -fsSLO "$base/mediawiki-provider.wasm.sha256"
   chmod go-w mediawiki-provider.wasm
   shasum -a 256 -c mediawiki-provider.wasm.sha256
   cd ..
   ```

   For a broker that stays up, [install it by digest](https://dekopon-agents.github.io/providers/ship/#install)
   instead.

2. In `broker.yaml`, add this under `providers:`

   ```yaml
     - providers/mediawiki-provider.wasm
   ```

   and this under `capabilities:`, with its indentation. Reading ten sections takes twelve requests.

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
       capabilities:
         mediawiki.search: {}
         mediawiki.page: {}
         mediawiki.links: {}
         mediawiki.outline: {constraints: {http: {maxRequests: 2}}}
         mediawiki.section: {constraints: {http: {maxRequests: 12}}}
   ```

3. Add this to `policies.cedar`. It lets `alice` use the command through the agent `starter`.

   ```cedar
   @id("starter-wikipedia")
   permit(principal == Dekopon::Principal::"alice",
          action in [Dekopon::Action::"mediawiki.search", Dekopon::Action::"mediawiki.page",
                     Dekopon::Action::"mediawiki.links", Dekopon::Action::"mediawiki.outline",
                     Dekopon::Action::"mediawiki.section"],
          resource == Dekopon::Provider::"mediawiki")
   when { context has via && context.via == "dekopon-gatewayd"
        && context has agent && context.agent == "starter" };
   ```

4. In `catalog.yaml`, the agent's `instructions` say it has one command
   and nothing else. Change both: it can also run
   `wikipedia`, starting with `wikipedia --help`.

5. Check the files, start the broker and the gateway as the starter shows, and ask.

   ```sh
   dekopon-brokerd check broker.yaml
   dekopon-gatewayd fauxlack post --from alice --in dalice 'Who was Ada Lovelace? Look on Wikipedia.'
   ```

## Another language or wiki

Add this to `broker.yaml`, and change `allowedHosts` to the same host. A broker reads one wiki at a time.
The wiki has to answer at `/w/api.php` and `/w/index.php` under `baseUrl`.

```yaml
providerSettings:
  mediawiki:
    baseUrl: https://fr.wikipedia.org
```

## What it leaves open

- Anybody can edit Wikipedia, so what a page says can steer the agent that reads it.
- What the agent searches for goes to whoever runs the wiki.

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as you choose.

Report a security hole [privately, in the main repository](https://github.com/dekopon-agents/dekopon/security/advisories/new),
not in a public issue.
