# Cloud Saves Client integration

Discover userDataVersions containing 2 on capabilities, then obtain serverId and userId from authenticated GET /api/v1/me. Use independent device sessions for upload. Browser sessions support personal management with normal CSRF protection. Guest requests fail with 401 and PATs cannot use these personal routes. A valid identity with insufficient credential type receives 403. Device ID identifies the writer, never the owner.

All routes below are relative to /api/v1. Let A be /me/user-data/apps/{app}, G be A/groups/{group}, and S be G/formats/{format}. URL-encode each segment. See [OpenAPI](openapi.yaml) for the JSON schemas.

| Method and route | Contract |
| --- | --- |
| GET /me/user-data | Accessible builds, personal streams and private byte usage. |
| GET A/declaration?releaseId=…&targetPlatform=…&hostPlatform=…&runtime=… | Version and groups, with binding, effective policy, environment, scopeDigest and declaration revision IDs. A target without a declared location returns no group. |
| PUT G/preferences/{binding} | Send env, scopeDigest and enabled for an explicit choice. 204. |
| GET S/head | head is null or revision metadata. |
| GET S/revisions | items includes retained historical and conflicting versions. |
| GET S/revisions/{rev} | Metadata, inventory and explicit deleted entries. |
| POST S/uploads | Idempotency-Key required. Send env, scopeDigest, baseRevision (explicit null for first sync), complete inventory and deleted. Each inventory entry has source, key, size and lowercase sha256. Deleted contains exactly the source/key pairs removed from the base. Returns uploadId and missing entry indices in sorted (source,key) order. Comparison only examines this owner's content. |
| PUT S/uploads/{id}/entries/{index} | Supply raw bytes. Verify size and SHA-256 locally as well. 204. Safe to retry the same entry before commit. |
| POST S/uploads/{id}/commit | No body. 201 published, 200 unchanged, or 409 with status conflict, revisionId and previousHead for a preserved competing snapshot. Retrying the same upload returns its result while valid. |
| GET S/revisions/{rev}/entries/{index}/content | Authorized raw bytes from that inventory only. |
| POST S/decisions | Idempotency-Key required. Send expectedHead, sourceRevision and action restore, keepHead or useAlternative. Success returns revisionId. Re-read on a stale head. |
| DELETE S/data | Supply confirmGroup and expectedHead (nullable). Successful whole-stream deletion returns 204. |

A 409 problem with code scope_changed requires renewed discovery before retry, incomplete_upload requires missing bytes. A conflict snapshot has a structured publication result. Handle 400 malformed selection, 401 expired credential, 403 forbidden, 404 inaccessible/missing resources, 409 conflicting retry/precondition, 422 invalid declaration, 429 busy, 507 quota. After an expired upload or uncertain result refetch the head and retained revisions before retry. Reuse an idempotency key only for the same request and identity. Do not retry quota or consent failures blindly.

## Effective defaults and Client M8

Cloud policy version 1 is required with manifest version 2. Plans report enabledByDefault, disabledByUser or disabledByAdministrator. PUT A/policy changes the account preference for the application; the group preference applies across targets. The portal and device share these settings. Revocation invalidates pending uploads. Core automatically enrolls eligible managed installations and performs first synchronization during refresh; a known account conflict can require explicit local review.

## Shared Client Core responsibilities

Desktop, Decky and CLI should call the same Core implementation for host detection, Release selection, runtime selection, installation, Wine/Proton integration, launch and local synchronization. Pass the actual Release, host platform and runtime to Server plan resolution. Core interprets the returned portable roots and selectors, enumerates and hashes device-local data, extracts and patches INI properties, and manages account-scoped offline work and recovery. A declaration using existing selectors and adapters should work through all three interfaces without application-specific code.

Core compares the local snapshot, recorded base and remote head. Present divergent versions to the owner and submit their explicit choice with the expected head. The Portal can submit the same user decision. If the head changed during review, fetch the new state and present it again. The Server preserves alternatives and validates the decision transactionally. Its response identifies the authoritative cloud revision. Core still has to stage and safely apply that revision on the device.

## Local lifecycle

Persist base revision, consent, staged content and pending job ownership under (serverId,userId,appId,groupId,formatId). Revalidate /me on resume. A different user or Server cannot inherit a pending job. On logout quarantine old-account stages and secrets. Switching accounts on a shared OS profile requires an isolated managed root or explicit resolution of observed directory ownership. Unknown historical provenance alone does not require import.

Before launch resolve the actual Release and execution environment, compare local hashes, the recorded base and remote head. When both sides have independent content preserve both and ask. When only cloud changed, stage, hash and validate the complete inventory before applying it. Serialize local writes with game launch and other sync operations. Reject link traversal, symlink/reparse-point swaps, unsafe names and case collisions. Recheck local preimages before replacement. Journal multi-file changes and recover using staged originals. Never write live game files. The INI adapter patches only declared scalars and preserves all other local bytes.

After exit wait for settled files, take a consistent snapshot and recheck it before commit. An interrupted launch or partial enumeration cannot imply deletion. Offline play remains available. Keep pending snapshots and conflicts durable across shutdown and authentication loss. A restore of a cloud revision changes the server head. Apply it locally only through the same safe path. Cross-platform and cross-architecture synchronization uses shared logical source IDs and requires verified game behavior.

For the native UT99 ladder and UT2004 career selectors, exact versions and physical acceptance limits, see [OldUnreal evidence gates](user-data.md#oldunreal-evidence-gates). Both use observed gameHome data and the ordinary ownership and scope-digest checks.

### Platform selection

Core supplies targetPlatform from the active installation plan. Server verifies it against the release's allowed installation targets. This covers releases that support multiple targets. Host and runtime describe execution context and cannot redirect the target mapping. A valid new release or artifact needs no separate Cloud Saves declaration.
