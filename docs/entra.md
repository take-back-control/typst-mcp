# Authorization and Entra setup

## Shape (RFC 9728 / MCP authorization)

The path-inserted shape, not the older origin-only metadata:

| Piece | Value |
|---|---|
| MCP endpoint | `{origin}/mcp` |
| `resource` (RFC 9728) | `{origin}/mcp` |
| Metadata | `/.well-known/oauth-protected-resource/mcp` |
| Origin probe | `/.well-known/oauth-protected-resource` (same document) |
| 401 on `/mcp` | `WWW-Authenticate: Bearer resource_metadata="{origin}/.well-known/oauth-protected-resource/mcp"` |
| `authorization_servers` | `{origin}` — this process, not Entra directly |
| AS metadata (RFC 8414) | `/.well-known/oauth-authorization-server`, also served at `…/mcp`, `/.well-known/openid-configuration` and `…/mcp` |
| DCR (RFC 7591) | `POST /register` |
| Proxied to Entra | `GET /authorize`, `POST /token`, `GET /oauth/callback` |

That is the setup with `TYPST_MCP_DCR_CLIENT_ID`. Without it, `authorization_servers` is
the Entra issuer and the endpoints in the last three rows are not available.

The server validates Entra access tokens. Claude Desktop/Cowork insist on
Dynamic Client Registration, so this process also fronts Entra: it serves
RFC 8414 metadata with a `registration_endpoint`, a `/register` shim that
hands out a pre-provisioned public client, and same-origin `/authorize`
+ `/token` that proxy to your Entra tenant. Entra only ever sees
`{origin}/oauth/callback`.

That indirection is what makes native clients work at all. Grok Bot and Cursor
call back to private-use schemes (`grokbot://…`, `cursor://…`), which a web
app registration cannot hold; the proxy stores the client's redirect URI,
hands Entra its own HTTPS callback, and restores the scheme on the way back.
Only URIs listed in `TYPST_MCP_OAUTH_REDIRECT_URIS` are accepted, at
`/register`, `/authorize` and `/token` alike — an exact allowlist,
except that the port of an `http` loopback entry is ignored, and cleartext `http`
only on a loopback host (RFC 8252 §7.3). There is no
"allow insecure URIs" switch and there will not be one.

## Entra app (click-path)

typst-mcp already speaks Entra OIDC. Create the app in **this org only**; do not
invent tenant or client GUIDs — copy them from the portal after the app exists.

1. Entra admin center → **Identity** → **Applications** → **App registrations** → **New registration**.
2. Name: `typst-mcp`.
3. Supported account types: **Accounts in this organizational directory only**.
4. Redirect URI: **none on this API registration**. The redirect URIs belong on the
   second, public-client registration below.
5. **Expose an API** → set the Application ID URI. That value is the **first** entry
   of `TYPST_MCP_OIDC_AUDIENCE`.
6. Add a scope named `render` (the code default).
   In the **Manifest**, set `requestedAccessTokenVersion` to `2`. The default gives v1.0
   tokens, whose issuer does not match the one in step 7.
6b. Overview → copy the **Application (client) ID** of this API registration and
   append it to `TYPST_MCP_OIDC_AUDIENCE` after the URI. This is not optional
   housekeeping: with `requestedAccessTokenVersion: 2`, every access token Entra
   mints carries the **GUID** in `aud`, so a server configured with the URI alone
   401s every request and clients loop through re-auth forever.
7. Overview → copy **Directory (tenant) ID**. Then:
   - `TYPST_MCP_OIDC_ISSUER=https://login.microsoftonline.com/<tenant-id>/v2.0`
   - optionally `TYPST_MCP_OIDC_TENANT_ID=<tenant-id>` so a token from another
     directory cannot authenticate here.
8. Create a second registration as the public PKCE client and pre-authorise it for the API
   scope. Under **Authentication**, add the platform **Mobile and desktop applications**
   (not single-page application) with `https://<your-host>/oauth/callback` as its only
   redirect URI, and turn on **Allow public client flows**.
9. Set that public client's id as `TYPST_MCP_DCR_CLIENT_ID` and configure the exact client
   callbacks accepted by the bridge in `TYPST_MCP_OAUTH_REDIRECT_URIS`. Claude/Cursor/Grok
   callbacks terminate at typst-mcp and are never added to Entra directly.

Store issuer, audience, tenant salt, and signing secret in your secret manager.
The image pull secret is whatever your registry requires.
