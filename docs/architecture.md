# App Depot Server architecture

This document defines the current product contract. App Depot Server is a self-hosted service for storing, cataloging, publishing and distributing arbitrary software artifacts. Standard App publication requires only an App name and one file or a directory tree containing at least one regular file. Derived App publication requires a valid RecipeV1. Software-specific declarations are optional. The Server need not determine whether content is executable and never executes uploaded payloads. Installation, execution, runtime management and device integration belong to independent clients.

## Server and Client Core responsibilities

The Server is authoritative for App identity and metadata, platform-targeted Releases, stored Artifacts, and versioned installation, launch and user-data declarations. It validates declarations, retains their history and resolves deterministic plans for the Release and environment specified by a Client. Store workers acquire and prepare application content on the Server using bounded operations. Contributors describe application-specific knowledge through versioned declarations. Adding an application that uses supported operations requires only a declaration change. Store declarations cannot introduce scripts or executable handlers.

Client Core detects the actual host, selects a compatible Release and execution runtime, resolves device-local paths and executes installation and launch, including Wine and Proton integration. Desktop, Decky and CLI should share Core implementations of these policies. Core discovers Managed and Observed data, enumerates and hashes local files, extracts and patches selected structured properties, and owns device-side synchronization planning, staging, journaling, recovery and offline state. It isolates local state by authenticated account and coordinates synchronization with game launch and exit.

For shared state the Server authenticates and authorizes each request, verifies private content, publishes revisions atomically and enforces concurrency, quota, retention and garbage collection. Divergent snapshots from a stale base are retained as conflicts. The Client compares local and remote state, presents the alternatives and obtains the user's decision. The Portal is also a Client for personal history and conflict decisions. The Server checks ownership and the expected head and atomically records the explicit decision. Choosing preferred gameplay progress or configuration belongs to the user.

## 1. Entities and identities

An **App** has a stable server-generated UUID, a human-readable name, a separate mutable slug, an owner, visibility, optional declarations and Draft or Published state. Changing its name or slug does not change its UUID. The App kind is chosen at creation and is immutable. Existing and upload-created Apps are `standard`. A `derived` App has its own catalog identity, artwork, declarations and lifecycle. A freed slug may be reused.

A **Release** belongs to an App and has a stable internal ID, an optional user-visible version and optional declarations. For a minimal upload, the Server creates a Release as an implicit technical revision: users need not manually create or name it. A Published Standard Release contains at least one Artifact. A Published Derived Release owns a frozen [RecipeV1](recipe-v1.md). New publications persist immutable target-specific RecipeLockV1 snapshots and retain the selected dependency Releases. Historical releases without snapshots continue to resolve dynamically. Its installation plan uses authorized associations in dependency Releases and adds no materialized Artifact to the Server.

An **Artifact** is one immutable file or directory tree with a content identity. An Artifact tree contains at least one regular file. The same content may be used by multiple Releases. A **Release–Artifact association** attaches an Artifact to one Release and owns Artifact-specific declarations in that Release's context. Identical bytes may have different declarations in different Releases; shared byte storage does not merge mutable metadata.

A **CAS object** is an immutable content-addressed storage object. Regular files are verified with SHA-256; verified bytes may be reused across legitimate references. App UUID, Release ID, Artifact content identity, CAS object identity and declaration revision ID have distinct meanings and purposes. Matching digest strings do not make them interchangeable. Name, slug, visible version and declaration revisions do not determine content identity.

## 2. File tree contract

A file Artifact's identity is the SHA-256 of its bytes. A directory Artifact's identity is SHA-256 of its versioned canonical binary tree representation, independent of its source root name, absolute path, ingestion method, App, Release and declarations. The exact format, validity rules, ZIP mapping and test vectors are specified in [Canonical Tree Identity v1](tree-identity.md).

The portable representation uses `/` to separate components and preserves their Unicode sequences without case conversion or normalization. Invalid paths and unsupported filesystem entries are rejected. The executable flag is the only portable permission attribute. Empty nested directories are represented explicitly; a tree must contain a regular file. A valid tree may be impossible to materialize on a particular client filesystem; the client checks destination compatibility before writing it.

## 3. Upload and publication

**Upload** transfers and verifies content; it does not publish it. **Registration** binds an App, Release, Artifact and verified CAS references but does not automatically publish the Release either. **Draft** permits editing; a Draft App may have no payload. **Publication** is an explicit operation making a complete Release available subject to visibility and access policy. **Visibility** governs access to metadata and content rather than Release state: Published may remain Private.

The administrative Store acquires verified upstream components and prepares a Standard App through ordinary BareTree registration. Adding a Store entry authorizes a separate publication operation after its installation declaration resolves. An administrator may also authorize publication of verified upstream updates. Catalog revisions and upstream versions have independent lifecycles.

The minimal user flow is to provide an App name, select a file or directory, wait for receipt and verification, then publish immediately or continue in Draft. The Server creates the App, implicit Release and Artifact association without requiring a version, platform, entrypoint, installer, manifest, category or other software metadata. Draft Release composition may change. Publication freezes composition. Changing a Published Release's Artifact associations or Recipe requires a new Release. Editing declarations does not. If the last Published Release is deleted, the App returns to Draft.

Channels are optional. Each channel is a named mutable reference from an App to one of its Published Releases; there are no mandatory built-in channels. Moving a channel changes neither the Release, Artifact content nor access rights. Movement history is retained for the lifetime of the App, except records that must be removed with a deleted Release or App.

## 4. Declarations

Declarations may belong to an App, Release or Release–Artifact association. All software-specific declarations are optional; declaration data may be any valid JSON value, including `null`. Server-managed fields are separate from user declarations. User data cannot override identities, owner, access control, visibility, lifecycle state or current-revision references. Standardized declarations and extension fields may coexist; a collision with a reserved Server field is invalid.

Possible declarations include names and descriptions, platforms and architectures, version information, runtime requirements, entrypoints, installation hints, dependencies, user-data locations, licenses, artwork, categories and tags. These general metadata fields are optional. [InstallationManifestV1](installation-manifest-v1.md) optionally defines Release preparation, while Association launch declarations and RecipeV1 retain their own roles. The Server stores declarations without executing them. A client interprets only declarations it understands and acts only with the necessary authority. Unknown fields may be stored and returned, but do not by themselves make executable instructions trusted.

An optional typed convention lives inside an object-valued declaration's `data.appDepot` object. App declarations may use `summary` (string, at most 280 characters), `description` (string, at most 10,000 characters), `kind` (free-form string, at most 80 characters), `developer`, `publisher` and `license` (strings, each at most 160 characters), `homepageUrl` (absolute HTTP or HTTPS URL without credentials, at most 2048 characters), and `tags` and `categories` (each an array of at most 32 distinct strings, each at most 80 characters). Release declarations may use `notes` (string, at most 10,000 characters), `platforms` (array with the same limits as tags) and `runtime` (object with optional string `name` and `version`, each at most 160 characters). Release–Artifact association declarations may use `label` and `purpose` (strings, each at most 160 characters) and `description` (string, at most 2,000 characters). All these fields may be absent; empty form values remove the corresponding property. No vocabulary is imposed for kind, platforms, runtime or purpose. App identity, ownership and visibility remain separate from declarations.

Association declarations may also contain optional `data.appDepot.entryPoints`, an array of at most 100 objects. Each has a stable `id` within the association (1–80 ASCII letters, digits, `_` or `-`), optional `label` (1–160 characters), a `target`, and optional `platforms` (at most 32 distinct nonempty strings of at most 80 characters each). `target` is `{ "type": "ArtifactFile" }` for a single-file Artifact, or `{ "type": "TreeFile", "path": "bin/start.sh" }` for a Tree Artifact. The latter path is the exact original portable relative path in that Artifact's immutable inventory, not a host or CAS path. The path obeys Tree Identity v1 and must identify a regular file. The target is a file reference only; its presence and the portable executable flag never imply permission or a method to run it. Multiple points, or none, are allowed. A point without the `launch` object below remains a non-executable legacy hint.

### Native portable launch v1

An entry point MAY additionally contain `"launch":{"method":"NativePortableV1","workingDirectory":"System64","arguments":["-log"]}`. This optional, association-scoped object is the only standardized launch operation. Its target is the enclosing entry point's `target`; there is no second path or Artifact identity. The same immutable Artifact can therefore have different launch declarations in different associations. `NativePortableV1` means direct creation of the declared native process from verified, materialized Artifact bytes, without a shell, installer, runtime preparation, dependency download, privilege escalation or Server-side execution. The method identifier includes its version; unknown methods or versions are unsupported and inert. `launch` MUST be an object and `method` MUST be the exact string `NativePortableV1` to use this method. Unknown properties are preserved, have no v1 effect and must not be treated as commands; a semantic extension requires a new method identifier. The `launch` object is optional for every entry point and every Artifact.

For `NativePortableV1`, the entry point MUST declare a nonempty `platforms` array. Interoperable tokens are exactly `linux/x86_64`, `linux/aarch64`, `windows/x86_64`, `windows/aarch64`, `macos/x86_64` and `macos/aarch64`; matching is case-sensitive and has no aliases. These names describe host OS and CPU architecture, not binary format guesses. Custom/unknown tokens remain valid stored metadata but do not match a host under v1. The effective set is the intersection of the point's known tokens with known tokens in Release `data.appDepot.platforms` when that field is a nonempty array; absent or empty Release platforms impose no additional constraint. An empty effective set is not launchable under v1. A malformed Release or entry-point platform list is invalid for v1 launch assessment, without invalidating the raw declaration or download. A client matches its own OS/architecture exactly against the effective set and reports unknown constraints as unsupported rather than guessing from filenames.

`workingDirectory` is an optional UTF-8 string naming a directory relative to the verified Artifact root. Omission means the target file's parent directory (the root for `ArtifactFile`). The empty string explicitly means the Artifact root. A nonempty string MUST be an exact Tree inventory directory path obeying Tree Identity v1 path syntax; it MUST exist as a Directory entry and cannot be a file, absolute path, `.`/`..` traversal, backslash path, symlink or host path. For a File Artifact only omission or the empty string is valid. Clients resolve the target and directory using filesystem-safe operations inside their verified materialization; an inaccessible or unsafe local destination makes launch unavailable even when Server assessment is valid. They never substitute a guessed directory.

`arguments` is an optional array of literal UTF-8 process arguments, defaulting to `[]`. It contains at most 64 strings; each is at most 4,096 UTF-8 bytes and the array totals at most 16,384 UTF-8 bytes. Empty strings are allowed; control characters, including NUL, are forbidden. Each string is passed as one argument directly to a process API. There is no shell parsing, quoting syntax, variable substitution, environment expansion or placeholder evaluation. No environment override is standardized in v1. Existing free-form Release `runtime.name` and `runtime.version` remain descriptive and create no preparation operation or executable requirement.

All associations and entry points remain separately selectable. For a host, zero applicable supported points means no declared launch, one means one candidate, and two or more mean the user MUST select a specific association and entry-point ID; array order, version strings, file names and executable flags do not break ties. Server assessment reports overlapping supported points within one association as `selectionRequiredFor`, but cannot decide device readiness or select across associations. A compatible client MUST verify Artifact identity, check the target and working directory against verified content, check its own platform and method support, and require explicit user intent before direct execution. Server declarations are authoritative metadata, not device authorization. The Server neither installs nor executes content.

The Portal validates fields it edits, retains unknown properties both inside and outside `appDepot`, and writes the entire declaration with its strong ETag as a new revision. A read-only Server assessment keeps the existing entry-point target statuses `Valid`, `Missing`, `NotFile`, `Invalid` and `Unsupported`; separate `launchStatus`, `launchReason` and `effectivePlatforms` fields report declarative v1 support. `selectionRequiredFor` reports known platforms with multiple valid points in one association. Assessment does not change declaration data, prove local runtime readiness or authorize execution. The Server still stores any JSON value, including `null`, without making entry points or launch metadata a condition of registration or publication. Non-object, older and unresolved declarations remain accessible through the JSON editor and existing API. The convention carries no App, Release, Artifact or association identity and must not encode physical Server paths or host configuration. Artifact identity and Published Release composition are unchanged.

Current App artwork is a first-class App-owned binding, separate from declarations, Releases, original Artifacts and associations. Each role has at most one current binding, with an opaque binding ID and version, a verified SHA-256 content identity, detected image MIME type, byte size and decoded dimensions. Standard roles include icon, canonical logo and distinct Steam Library grids and hero; custom roles are allowed regardless of App kind. Older `steam.logo` bindings remain separate and accessible. New consumers prefer `logo`, falling back to `steam.logo` if needed; a legacy read of `steam.logo` resolves the canonical binding only when the legacy binding is absent. No database migration or automatic deletion merges existing bindings. ICO is accepted only for icon and normalized to bounded RGBA PNG before CAS registration. Artwork is optional even for Published Apps. Replacing a binding atomically selects new immutable CAS bytes after validation, while the old binding remains available until commit. No separate artwork revision history is required. App deletion removes bindings; shared CAS content survives until its last legitimate reference is gone. Current artwork and role assignments are enumerable without physical paths for future portability.

## 5. Import and source of truth

Declarations may arrive through embedded manifests, separate documents, web administration or API requests. Embedded manifests are optional. Sources are not automatically merged and have no implicit precedence: the user selects a source or explicitly resolves conflicting input. Upload without declarations remains possible.

Once incorporated, Server-stored declarations are authoritative for App Depot clients. Users can correct and supplement them through the Server without changing payload bytes. Original embedded metadata remains distinguishable from current Server declarations. The Server does not silently rewrite embedded manifests.

## 6. Revision history and consistent reads

App, Release and each Release–Artifact association have independent declaration histories. Each saved change creates a revision; older revisions remain available while their owner exists, and the current revision is identifiable. Restoring previous metadata creates a new revision. Concurrent edits do not silently overwrite one another. Clients detect declaration changes independently of content identity. A declaration revision creates neither a new Artifact nor a new Release and changes neither bytes nor Published Release composition.

A Draft Recipe uses the Release validator for edits and publication. It is independent of declaration revisions. A resolved installation lock captures one authorized catalog snapshot and remains separate from the published definition and from client installation state.

When the API returns combined declarations from multiple levels, the response represents a logically consistent snapshot. Permanent deletion of an owner removes its revision history; an association's history belongs to the association, not to shared CAS bytes.

## 7. Ownership, visibility and access

An App has an owner; the MVP has no Publisher organization entity. Visibility defaults to Private. Public access requires explicit configuration. The MVP supports local user accounts and personal API tokens without requiring an external identity provider. Authorization applies to metadata and content, including CAS-addressed reads: knowing a digest does not grant access to a private Artifact. Authentication protocol details and role hierarchy are not fixed here.

A global Server setting controls anonymous reads. When enabled, anonymous clients may read only explicitly Public resources that are Published and otherwise eligible for access. When disabled, anonymous reading is unavailable even for Public resources. Private resources remain protected in either case. Anonymous clients cannot upload, edit, publish, administer or delete content. A public API is a documented client-facing contract, not unrestricted anonymous access.

## 8. Permanent deletion

Explicit deletion permanently removes the selected user-managed object and its exclusively owned dependent data from active App Depot-managed state. The MVP has no trash, soft delete, grace period or user-facing recovery. Deletion immediately revokes access to the target, removes catalog records and associations, owned declarations and all their revision history, applicable channel references and history, artwork and other metadata, related temporary uploads and other dependent state. An Artifact record and metadata are removed when no surviving Release references it. A CAS object is deleted when no legitimate references remain; shared objects remain until their last such reference is removed.

Deletion is an observable operation with status. It recovers after interruption and leaves no permanently orphaned managed data. Acceptance of permanent App or Release deletion atomically revokes access before the API returns `202 Accepted`. Access revocation and physical cleanup are distinct. The API reports access revocation and incomplete physical cleanup separately; cleanup failures remain visible and can be retried without a user-facing trash mechanism. Success is reported only after all required managed-state and storage cleanup completes.

Server deletion does not erase offline-client copies, previously downloaded files, independent backups, ZFS snapshots or data retained by storage hardware. It does not guarantee physical secure erasure or give the Server authority to remove files from client devices. Client-side deletion belongs to the corresponding client. Shared-reference limits and cleanup failures are reported explicitly.

## 9. Storage and deployment

The single-node MVP uses SQLite for metadata and filesystem-backed CAS with SHA-256 verification. One OCI container runs API, Web UI and workers on the official M8 `linux/amd64` target. Docker Compose is the reference deployment; TrueNAS SCALE Custom App uses the same contract. One persistent data root, non-root operation, online backup and offline restore follow the [deployment and operations contract](deployment-operations.md). Specific deployment files are not defined here.

## 10. Public API

The API follows REST over HTTP at `/api/v1`. Structured resources use JSON; binary transfers use HTTP bodies. [API v1](api.md) defines routes and semantics, and [OpenAPI 3.1](openapi.yaml) defines machine-readable resources. The capabilities endpoint reports actual support. Catalog, management, publication and content transfer are available to independent clients without a Web UI; readers need no management privilege.

The catalog supports App, Release and Artifact discovery, optional channel resolution, and access to current declarations and their revision history. Separate resources exist for each applicable declaration level; a combined view across levels remains a logically consistent snapshot. Declaration changes use strong ETag and If-Match; conflicting concurrent edits are rejected while revision IDs retain their own meaning.

## 11. Content ingestion modes

**Bare ingestion** accepts one file or a directory tree and preserves original file bytes, relative path names, directory structure and supported portable attributes. Physical storage may use CAS instead of reproducing the original layout. An ordinary ZIP remains an opaque file Artifact unless the user explicitly selects archive-content import.

**Transport-archive import** is explicitly selected. ZIP supports Store and Deflate compression methods. [Windows Installer (Inno Setup) import](windows-installer-import.md) handles supported Inno Setup packages through Server Storage. The publisher creates the archive; the Server does not create publisher upload bundles, and bundle creation tools and packaging policy are outside its responsibilities. The Server receives the complete ZIP in temporary storage, verifies the archive, safely parses and validates its contents, registers the resulting file tree in CAS, then removes the temporary ZIP after successful registration. The transport ZIP is not a mandatory App Depot application format. Embedded declarations are not required; ordinary ZIP upload never switches to import automatically.

A reviewed installer import can add a Windows `NativePortableV1` entry point to the initial association declaration along with the versioned installation manifest. The association transaction checks the current Release platform constraints and connects the exact Tree file without changing its CAS identity. The declared process target is independent of installer prerequisites and installation readiness. Existing association declarations can be revised explicitly under the same authorization and ETag rules after publication. Published Artifact composition stays immutable.

**Server-storage import** reads a selected regular file, directory, explicitly selected ZIP or reviewed Windows installer directory from the built-in App Depot Inbox or an operator-configured root. Inbox is an Admin-only persistent landing directory beside, and outside, the managed data root; custom roots may grant access by user ID. Logical root IDs govern source browsing and selection; HTTP clients never supply absolute host paths. The import browser is read-only. The Server scans and verifies source bytes, then uses the same resumable staging, independent verification, CAS promotion and registration path as HTTP upload. A file, tree and ZIP-content import produce the same Artifact identities as their HTTP counterparts. Source content is never modified or automatically deleted and is not a dependency of a completed Artifact. App deletion does not delete Inbox content. An opaque ZIP file remains a File Artifact unless ZIP-content import is explicitly selected.

Equivalent relative paths, file bytes, directory structure and executable flags yield the same canonical tree identity through bare ingestion and ZIP import. The ingestion method is absent from Artifact content identity.

## 12. Upload sessions, integrity and registration

Upload uses resumable sessions and bounded memory even for very large files. ZIP transport resumes by byte range without understanding internal archive file boundaries. For trees, an inventory is sent first and then missing files; previously verified content is not needlessly retransmitted. Concurrency adapts to load and is bounded by Server resources. Chunk sizes, range bookkeeping, retry algorithms and exact concurrency limits are not fixed here.

The MVP deduplicates whole files in CAS. The Server independently verifies received bytes before trusting their identity; client-supplied hashes are claims, not proof. A previously verified CAS object can be reused without a mandatory full rehash on every access; it is reverified when necessary. Optional integrity audits do not block every download. Unnecessary reads, copies and hashing passes are avoided without weakening verification. Sequential transfer may allow hashing during receipt; resumed or out-of-order transfer may require another pass.

An Artifact becomes available only after complete receipt, integrity and required import validation, safe CAS commit and consistent catalog registration. Partial uploads and incomplete imports do not appear as complete published Artifacts. Acknowledged upload progress survives process restart but may be invalidated after power loss. `Completed` requires durable CAS content and SQLite registration. Recovery, finalization and garbage collection follow the [reliable upload and commit contract](upload-commit.md).

ZIP import applies configurable storage quotas, free-space checks, bounded memory and concurrent work, and protection against unsafe paths and resource exhaustion. Malformed and unsupported ZIP structures are rejected, and extracted files are validated before registration. Configurable quotas do not disable essential safety checks; arbitrarily small fixed limits must not exclude legitimate large imports. Peak temporary capacity accounts for the complete transport ZIP and generated objects. Temporary data is not registered CAS content. Interrupted or failed imports can be recovered or cleaned without permanent orphaned data; zero-copy or guaranteed single-pass processing is not assumed.

## 13. Content download

Clients receive a logical Artifact representation independent of internal CAS layout. A directory provides a file inventory and access to each file's content with HTTP Range. Clients can resume downloads, reuse already verified local files, and construct the final directory directly during transfer without downloading and extracting a complete archive. Archive export is outside the MVP download contract. Internal CAS paths and physical object addresses do not become public API dependencies. Every download is subject to authorization. Application installation and runtime preparation remain client responsibilities.

## 14. Local-network transfer priorities

App Depot is LAN-first. The MVP targets large individual files, including archives around 100–200 GB or larger, and trees with many files of varied sizes. The goal is high effective throughput with bounded memory, efficient network use, and no unnecessary disk reads, copies or hashing. Evaluation spans source reads, network transfer, temporary writes, hashing, CAS writes, metadata operations and finalization rather than network speed alone.

Transfer parameters and adaptive parallelism are tunable based on benchmarks. One sequential transfer can outperform multiple ranges for a large file; parallelism may help for many small files. Local-network transport may have a dedicated performance profile, but retains the same API, access control, integrity verification, domain model and content identity. WAN optimization belongs to later work. Unverified numerical performance targets are not fixed here.

## 15. Implementation structure

The Server is a Rust modular monolith with domain, application, infrastructure and HTTP Server boundaries. SQLite coordinates catalog state and durable operations; the filesystem stores CAS objects and temporary transfer data. Local Dev/Preview workflows use the real Server, SQLite, CAS and API. This structure implements the contracts above without changing public API, identity, authorization or durability rules.

## 16. Future application portability

Future work may export one App, a selected Release and its original Artifacts, current artwork and current App, Release and association declarations as a self-contained logical package. A possible layout has `original/`, `artwork/`, `declarations/` and an integrity and relationship manifest; this is a direction, not a package-format specification. Metadata and artwork work must preserve immutable content-addressed original Artifacts, independently identifiable content-addressed artwork with explicit current references, and portable declarations that do not depend on physical Server paths. The App, Release, Artifact and association remain distinct entities; portable metadata must not depend on local absolute paths, host configuration or Server database IDs. A unified logical package does not require physically duplicating entire App directories. Export, import, snapshot generation and package validation are outside the current scope.

Installation discovery is a bounded reader over staged files or registered Tree
inventories. The registry combines known filenames, executable or container headers,
product markers and DirectX companion structure. These observations classify packages
and do not authenticate publishers or establish installation readiness. Registered
discovery verifies inspected CAS bytes against inventory digests and proposes generic
InstallationManifestV1 prerequisites through an owner/admin endpoint. The publisher
applies them through the existing declaration revision flow.

## Logical applications and build targets

An App owns the product identity, library visibility, artwork and descriptive metadata.
A Release can declare one immutable target operating system and CPU architecture in
`buildPlatform`. Each build has its own publication order, artifact associations,
entry points, prerequisites and installation declarations. A target can receive
new versions while another target stays on an older working version. Identical
file content in separate Tree Artifacts shares CAS objects.

For example, create one App, then create a release targeting `windows/x86_64`.
Associate its Windows tree, select the executable in the Entry Point editor,
configure the installation plan and publish. Create a second release under the
same App for `linux/aarch64`, associate the Linux tree and configure its launch
declaration. Subsequent versions follow the same workflow. Clients listing
targeted builds can request `?platform=linux/aarch64&order=published` on the
App releases collection. Client runtime choices such as Wine do not change a
Windows release's target.

The stable App ID provides the namespace for future cloud save declarations.
A future compatible-data group can specify platform paths and format compatibility
independently of device, runtime, release, installation path or artifact identity.
A Wine prefix is not a save-data group.

## Identity and personal workspaces

A local account has one immutable UUID and one personal workspace. Server Admin
and Publish are permissions on that account. Each authorization decision uses
current account status. The database serializes changes affecting the last
active administrator. Disabling an account preserves owned Apps and personal
library flags. Deletion retains a UUID tombstone and requires resolving App
ownership first. Historical references remain attributable to the same UUID.

Each instance generates its own persistent UUID in its SQLite catalog. Restoring
the same instance preserves it. For a deliberately independent clone, keep the
copy offline and perform the following transaction on the **copy** before its
first network startup. Generate a fresh UUID with the operating system UUID
generator and bind it as the value of the UPDATE.

```sql
BEGIN IMMEDIATE;
UPDATE instance_meta SET value=:new_uuid WHERE key='server_id';
DELETE FROM browser_sessions;
DELETE FROM device_sessions;
DELETE FROM device_authorizations;
UPDATE users SET token_hash=NULL,token_issued_at=NULL;
COMMIT;
```

Remove the clone's copied ops/session-key while stopped so startup generates a
new signing key. Review copied observations before enabling network access.

The future save namespace is Server ID / User ID / logical App ID / save data
group. Device IDs identify synchronization participants. A release, runtime or
installation directory can change independently. Authorize each user-data
operation against its authenticated owner, including when that caller is an
administrator. Host administrators can read the underlying files and database.
Future save deletion needs an explicit lifecycle decision before introducing
storage for saves.

Personal Cloud Saves use owner-scoped SQLite content and optimistic immutable revisions. The Server resolves effective policy for verified bindings. Client Core verifies local ownership before applying that policy to device files. See [application Cloud Saves mappings](user-data.md).
