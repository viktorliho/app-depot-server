# Application Cloud Saves

The application owner or server administrator edits User Data on the application and chooses Validate and save. This authorizes bounded paths for each selected application target OS. Publishing another release or replacing an artifact requires no change. The declaration resides at appDepot.userData. Version 2 has one or more logical sources per group. Each source defines its selection once and supplies a locations object keyed by windows or linux. All sources in a group map the same targets. The complete [JSON Schema](../store/v5/schemas/user-data.json) defines file, files, directory and selective INI forms. Empty groups at the manifest level remove capability.

One account on one Server shares a single history per application and group. The existing snapshot API uses the constant internal format data. The administrator asserts compatible logical keys and contents across locations. Device, release, artifact, host, target architecture, execution runtime, file paths and usernames do not partition history. Independently incompatible data belongs in a different group. There are no runtime or build selectors.

Core sends the active installation target; Server verifies it against installation metadata. Core verifies the returned target and resolves semantic roots with its actual installation and runtime. Windows Known Folders use the current user or bound compatibility prefix; Linux supports gameHome, xdgData and xdgConfig. Both support bounded install sources; exclusively managed sources resolve under managedAppData. Missing mappings, unsafe scopes, unresolved roots or ambiguous targets cannot authorize deletion. Entries use source ID plus a portable path, file key or declared section/key. Directory filters match basenames and exclusions win.

Eligible groups are enabled by default. Administrative policy and persisted account or group opt-outs are evaluated on each operation. Uploads carry the effective scope digest and expected base. A changed scope invalidates a stale upload. Store refresh may update descriptive metadata on an unchanged authorized scope. A change to the selected data requires an explicit owner edit or reviewed template adoption.

## Coordinated development deployment

Use a clean data root and matching Server and Client versions. Recreate the application declarations on the clean instance, sign in with separate test devices and verify transfer before switching real clients. The current code reads only manifest v2; the deployed v1 Store channel remains an independent static publication. No migration or automatic deletion of an earlier library is provided.

## Structured scalar rules

iniProperties/1 supports valid UTF-8 with optional file BOM, exact or ASCII-insensitive identifier matching and unique selected scalar properties. Never transfer the original INI. A missing property and an empty value differ. Delete only through an explicit tombstone. Preserve original local spelling, BOM, newline style, comments, unrelated properties and their order. Reject ambiguous duplicate keys or repeated selected sections, unsupported encodings, continuations, ambiguous inline comments and ordered/multivalued properties. A missing local property may require application initialization before restoration. Do not invent defaults. Controls require a finite allowedValues list. Fail closed when a received value cannot be safely represented by the local dialect. No generic merging or executable adapter is supported.

## Persistence and retention

The private store keeps streams, uploads, revisions, decision receipts and owner-scoped content in SQLite. Verified bytes use (owner,SHA-256) identity within the private store. Application Artifact CAS and its garbage collector do not reference these blobs. A download needs its owner's accessible revision and inventory index. An administrator can manage App declarations and can read their own revisions. The hosting operator with unrestricted database access can read all bytes. Use HTTPS on untrusted networks.

A transaction commits an entire canonical inventory or leaves the old head intact. Identical current content returns unchanged. A divergent base creates a retained alternative while the current head remains active. Keep-current closes one alternative. Choosing an alternative or restoring history appends a new revision with parent and restoredFrom. Timestamps are informational. Expired partial uploads and unreferenced private blobs are collected. The newest 30 ordinary revisions, the head, outstanding bases and unresolved conflicts with their competing versions are protected. Each owner can retain 128 streams. Limits are 16 unresolved conflicts per stream, two pending uploads per user, 256 entries, 8 MiB per entry and 32 MiB per inventory. Verified content plus reservations for missing bytes cannot exceed 256 MiB per user or 4 GiB globally. Already-owned bytes can be reused at the storage limit. Uploads and retry receipts live 24 hours. Four concurrent request bodies and a 60-second body timeout bound ingress. Quota failures preserve committed history.

Disablement revokes credentials while preserving streams. Account or App deletion with private streams is blocked. The owner explicitly deletes a whole stream by confirming the group and expected head. After App access is lost, the overview retains an opaque personal cleanup handle. Content access still requires App authorization. The Portal backup is a library export. Only an exclusive host-level full copy preserves private streams.

## Store adoption

Store channel v5 supplies application-level Linux locations for the three OldUnreal games. Each source is restricted to the data below. Edited applications remain under operator control. See [Client integration](client-user-data.md) and [OpenAPI](openapi.yaml).

### OldUnreal evidence gates

| Product | Evidence | Acceptance and remaining limits |
| --- | --- | --- |
| Unreal Gold 227k_15 | Linux DefaultLinux.ini points to ../Save. The numbered Save{digits}.usa selection excludes Save.tmp. Historical Game Depot acceptance transferred a manual slot between CachyOS and Deck. | Verified in an isolated graphical Linux x86_64 session with the writable installation root. The current game saved Vortex2, the Server returned the slot through its private revision API, and the game loaded the restored slot and possessed the player pawn. Other targets and redirected paths require independent evidence. |
| UT99 GOTY v469e | On Steam Deck the player advanced from Oblivion through Stalwart. After restoration on CachyOS the ladder opened Fractal Reactor. | Native Linux x86_64 only. The approved ladder selects exactly UTMenu.SlotWindow/Saves[0] through Saves[4] in gameHome/.utpg/System/User.ini. Unrelated settings and formatting survived. Controls remain a separate candidate. |
| UT2004 ECE 3374-rc3 | The Liho / EPIC career arrived on Steam Deck from CachyOS with 250 credits. An in-game Forfeit reduced the balance to 200. The normal game menu restored that career on CachyOS. | Native Linux x86_64 only. The approved profile selects direct SP_*.uvx files in gameHome/.ut2004/Saves. The game warns about character unlocks for profiles from another machine. Unlock portability remains unverified. |

These fixtures do not establish Windows, macOS, Wine, Proton or cross-architecture compatibility. No game content or player profile is distributed with them.

## Windows Known Folder scope

Supported roots are Documents, Local AppData, Roaming AppData and Saved Games.
Saved Games is required by games that use the dedicated Windows known folder.
LocalLow may be useful for future games (for example Unity titles), but requires
its own evidence and authority decision. A broad user profile, Public, ProgramData,
Desktop, Downloads, Windows, Program Files, complete AppData or an entire drive
would expose unrelated data and is deliberately not a portable save root.
