# UserDataManifestV1 and private synchronization

## Ownership and resolution

A stream belongs to the authenticated user under the persistent Server ID, logical App ID, group ID and format ID. Renaming an account, replacing a device, publishing a platform build or changing an installation path preserves this namespace. Format IDs assert compatibility across every binding that uses them. Give incompatible versions different IDs.

The App declaration stores an optional `appDepot.userData` object. Its JSON Schema is [user-data.json](../store/v2/schemas/user-data.json). Ordinary declaration reads, If-Match writes and immutable declaration revisions apply. A Release can replace or suppress an existing binding through `appDepot.userDataOverrides`, an array of objects with groupId, bindingId and replacement (complete same-ID binding or null). The effective plan revalidates the result. Absent declarations yield no groups. Standard, Derived and imported Apps use the same mechanism. The Server resolves build target from the specified Release and exactly matches hostPlatform and runtime. Candidates are discoverable, but cannot authorize uploads.

Each approved binding enumerates sources beneath portable roots. A managed binding uses managedAppData. Observed bindings use install, gameHome, xdgConfig, xdgData, winDocuments, winLocalAppData, winRoamingAppData or macApplicationSupport where valid for the build. Windows guest roots resolve inside the actual Wine/Proton environment. Local root authority stays with the device. Bindings cannot request commands, a complete runtime prefix or traversal. Reject collisions and symlinks during local enumeration and replacement. Limit each observed home root to an explicit locally approved application directory. Never infer ownership from files already present on a shared OS account.

Each file selection produces one key named file, explicit file lists use their relative names, and directory entries use relative paths. Directory includes/excludes match basenames, with bounded depth, literal characters, *, ? and {digits}. Exclusions take precedence. For INI properties the canonical inventory key is the declared Section/Key spelling and content is the scalar UTF-8 value without BOM or newline. Consent binds to a server-generated digest of group, category and complete binding. A recommendation grants no consent. A changed digest requires review. Disabling discards pending work for that binding and retains history.

## Structured scalar rules

iniProperties/1 supports valid UTF-8 with optional file BOM, exact or ASCII-insensitive identifier matching and unique selected scalar properties. Never transfer the original INI. A missing property and an empty value differ. Delete only through an explicit tombstone. Preserve original local spelling, BOM, newline style, comments, unrelated properties and their order. Reject ambiguous duplicate keys or repeated selected sections, unsupported encodings, continuations, ambiguous inline comments and ordered/multivalued properties. A missing local property may require application initialization before restoration. Do not invent defaults. Controls require a finite allowedValues list. Fail closed when a received value cannot be safely represented by the local dialect. No generic merging or executable adapter is supported.

## Persistence and retention

Migration 0017 keeps grants, streams, uploads, revisions, decision receipts and owner-scoped content in SQLite. Verified bytes use (owner,SHA-256) identity within the private store. Application Artifact CAS and its garbage collector do not reference these blobs. A download needs its owner's accessible revision and inventory index. An administrator can manage App declarations and can read their own revisions. The hosting operator with unrestricted database access can read all bytes. Use HTTPS on untrusted networks.

A transaction commits an entire canonical inventory or leaves the old head intact. Identical current content returns unchanged. A divergent base creates a retained alternative while the current head remains active. Keep-current closes one alternative. Choosing an alternative or restoring history appends a new revision with parent and restoredFrom. Timestamps are informational. Expired partial uploads and unreferenced private blobs are collected. The newest 30 ordinary revisions, the head, outstanding bases and unresolved conflicts with their competing versions are protected. Each owner can retain 128 streams. Limits are 16 unresolved conflicts per stream, two pending uploads per user, 256 entries, 8 MiB per entry and 32 MiB per inventory. Content plus conservative reservations cannot exceed 256 MiB per user or 4 GiB globally. Uploads and retry receipts live 24 hours. Four concurrent request bodies and a 60-second body timeout bound ingress. Quota failures preserve committed history.

Disablement revokes credentials while preserving streams. Account or App deletion with private streams is blocked. The owner explicitly deletes a whole stream by confirming the group and expected head. After App access is lost, the overview retains an opaque personal cleanup handle. Content access still requires App authorization. The Portal backup is a library export. Only an exclusive host-level full copy preserves private streams.

## Store adoption

StoreRecipeV2 accepts the optional userData object. Initial acquisition records the template and source, recipe revision and template digest on the App. Existing installations can explicitly review and adopt a catalog template independently of build adoption. The write checks the reviewed recipe and App revisions under one transaction. It changes only the relevant App declaration fields and creates no release, payload job or consent. The official generation 3 catalog has no enabled Cloud Saves bindings. The reference fixture tests declaration-only updates.

See [Client integration](client-user-data.md) for the wire and local lifecycle requirements and [OpenAPI](openapi.yaml) for request fields.

### OldUnreal evidence gates

The [candidate fixture](../crates/server/tests/fixtures/user-data-candidates.json) contains restricted Linux x86_64 native examples. Each passes declaration validation but cannot obtain an upload grant while marked candidate. A per-build format ID avoids an unsupported assertion of interoperability.

| Product | Evidence | Required before enabling |
| --- | --- | --- |
| Unreal Gold 227k_15 | Linux DefaultLinux.ini points to ../Save. The numbered Save{digits}.usa selection excludes Save.tmp. Historical Game Depot acceptance transferred a manual slot between CachyOS and Deck. | Create and reload a current numbered slot using the effective writable root, then repeat a transfer and load on each proposed compatible build. |
| UT99 GOTY 469e | The game-generated Linux ~/.utpg/System/User.ini contains Engine.Input/Space=Jump. UTF-8 scalar extraction and byte-identical reinsertion were checked. UTMenu.u declares five ladder slots and persists configuration. | Capture a real populated ladder and establish its serialized keys, encoding and load behavior. Keep controls separate from tournament progress. Never select the complete User.ini. |
| UT2004 ECE 3374-rc3 | The packaged configuration searches ../Saves/*.uvx. The candidate selects SP_*.uvx in ~/.ut2004/Saves. The game also creates separate Linux system configuration. | Create a current single-player profile, restore the profile with the game closed and load the team and ladder. |

These fixtures do not establish Windows, macOS, Wine, Proton or cross-architecture compatibility. No game content or player profile is distributed with them.
