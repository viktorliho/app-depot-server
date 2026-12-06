# Windows Installer (Inno Setup) import and installation declaration v1

Windows Installer (Inno Setup) is a Server Storage ingestion mode for supported unencrypted Inno Setup executables with embedded data or companion Inno disk slices. GOG offline installers and other compatible Inno Setup distributions use the same import mode. NSIS, MSI, InstallShield and arbitrary self-extracting executables are outside its scope. It uses the innoextract 1.9 CLI with known-version parsing, GOG Galaxy reconstruction when recognized by the backend, collision renaming and checksum checking. The backend recognizes Galaxy installers from publisher and URL headers. A game ID is optional and only enables inspection of matching GOG metadata. GOG distributions with external RAR archives require a separate backend. An Inno wrapper can carry only setup resources while the application lives in external archives. Analysis rejects recognizable ISDone/unarc wrappers whose listed files are all temporary resources or icons. Other custom script dependencies may be invisible to the extractor. Unsupported formats, password-protected installers, missing or corrupt volumes and unsafe outputs fail before registration.

The extraction product is one original Tree Artifact. It retains recovered application files, language variants, redistribution packages and setup resources together. The complete tree preserves Inno Setup's extractor-mapped paths, including directories such as `app`, `commonappdata` and `tmp` when present. These mappings do not imply the installation destinations of the original Windows setup. Multiple imports into a Draft Release can create independent associations through the regular catalog model.

If the installer requires an external payload such as FreeArc, or uses an unsupported installer format, install the application locally on a suitable Windows device. In **Add Artifact**, choose **Directory tree** and upload the installed application folder, or copy it to an authorized server import root and select it there. Review the resulting Draft and configure any client-side prerequisites and launch entry point before publication. A directory import captures the selected files; registry changes and other machine-local setup actions require separate review.

## Analysis and import

Select a directory in the built-in Inbox or in an approved import root. The Server enumerates regular `.exe` candidates. One candidate is selected automatically. Multiple candidates require an explicit basename. The backend recognizes the executable by parsing Inno setup metadata. For the selected basename, the Server includes matching `.bin` and hyphen-suffixed `-*.bin` volumes. Standard Linux filename spelling applies. Other files in the source directory are ignored.

Analysis copies the candidate set into private staging with SHA-256 and rechecks file identity, size, modification and change timestamps and companion names around the copy. The extractor parses the table, lists distinct output paths, and tests data checksums and volume availability without materializing the application. A corrupt or missing volume returns a structured error. A successful report has an empty `missingVolumes` list. Analysis describes its verified source snapshot and never creates a catalog resource. Browser progress is indeterminate and the caller can cancel the request.

The Server signs the report's identity, including the original file hashes, with the authenticated principal and the selected logical root and directory. Import requires this `analysisId` and selected setup. It independently snapshots the chosen source again and validates the signature before extraction. A changed source requires a fresh analysis and request key. The snapshot protects extraction from later Inbox edits. The original files are opened read-only through the same no-follow source-root traversal as other Server imports.

Extraction combines backend extraction and checksum testing and requires the resulting regular file paths to match the inspected list. Duplicate destination names use innoextract's `rename` mode to preserve alternative files. Original Windows timestamps and permissions are outside this contract. The Server checks the output paths, entries, sizes and SHA-256 before passing them to the ordinary BareTree upload coordinator. That coordinator verifies the staged files independently, creates CAS objects and registers the Artifact and its association atomically with the initial installation declaration. Retry with the same key uses the established import binding and acknowledged upload ranges or returns the completed registration. An incomplete extraction has no Artifact or Release. Completed registration creates or modifies a Draft Release, which can then be published explicitly.

## Association declaration

The initial declaration at `data.appDepot.windowsInstaller` is `InstallerSourceManifestV1`. Earlier GOG imports retain their original source declarations, entry point IDs and Tree identities. The Portal can display that stored evidence without rewriting it. The new source declaration belongs to the association, so the context and annotations have independent history even when immutable Tree content is shared by multiple releases.

| Field | Contract |
| --- | --- |
| `version` | Integer `1`. |
| `analysis` | Parser and source evidence. This includes product name, Inno setup data version, optional GOG game ID, backend and version, original basenames, sizes, SHA-256 and detected volume signatures. Includes installer UI language tags, counts for language-tagged file destinations, recoverable file count and rounded size estimate where available. |
| `analysis.optionalComponents` | Null. The v1 backend cannot reliably reconstruct optional component relationships and conditions. |
| `analysis.unknownActions` | Categories which require investigation or explicit user input, including setup scripts, post-install actions, configuration, registry, prerequisite order and arguments. |
| `detected` | Explicitly heuristic classification. The Windows family follows Inno Setup. Recovered `.exe` paths outside recognized redistributable directories are candidates (up to 128). Existing manifests retain their original list. Redistributable groups are path hints under `__redist`, `redist` and `_commonredist`. A directory grouping is evidence of preserved files. |
| `user` | Optional publisher annotations from the review form. Empty strings represent an unspecified product-name override, application version, candidate executable and installation notes. An executable hint must identify a recovered regular file. Entry point creation additionally requires a reviewed executable candidate. |
| `payload` | The associated Tree, root-relative path convention, observed regular file count and exact total bytes. The association identifies the immutable Artifact. |
| `installReadiness` | `Unknown`. |

Analysis redistributable and executable candidates are selected using the same path heuristics as the `detected` summary. The counts of files carrying language tags and the installer UI languages provide evidence about localization. The backend does not interpret language selection code or guarantee that each tagged variant is separately installable. Application version remains a user annotation unless backed by separately verified evidence. Setup data version describes the package format.

### Launch entry points

Selecting a review candidate records it in the v1 manifest. The Portal offers entry point creation for a selected candidate. It preselects the suggestion when the package identifies one primary Windows executable, and the publisher may change it or decline entry point creation. If requested, the Server validates the exact recovered Tree path, Windows host platform, optional working directory and literal arguments. Registration writes the manifest and the `installer-launch` entry point in one association revision. Identical content retains its existing CAS identity. A candidate is based on the extracted path and extension. It carries no guarantee of executable architecture, required setup actions or successful execution.

For older manifests, an authorized owner or administrator can open the Artifact Explorer and select **Create entry point from installer candidate**. Review the prefilled point and explicitly save it. The regular association declaration ETag and validation apply, including for Published Releases. Existing releases and previous revisions are unchanged until the user saves a new revision. Publication still fixes Artifact composition.

This association manifest records source evidence. Installer registration can seed the separate [InstallationManifestV1](installation-manifest-v1.md#installer-integration) Release declaration with recognized executable prerequisites and publisher-confirmed localization. Older imports may be configured explicitly without reimporting. The source manifest uses the ordinary editable declaration API. Servers and clients must treat declarations and downloaded payload as untrusted. A client can download and verify the Tree using the existing File/Tree API. Future installation clients must interpret configuration, language selection and prerequisite relationships with explicit user authority and validate paths and content on the target device. The Server runs only the Linux extraction backend. The import does not execute installers, prerequisites, scripts, Wine or Proton.

## Isolation and operational limits

The backend runs as a non-root Linux amd64 process. Landlock ABI 4 or later limits file access to the snapshot, an output directory and the extractor's runtime libraries. Seccomp bars sockets, subprocess creation and selected process and filesystem metadata operations. The original source and managed database and CAS are outside the extractor's access. Extraction enables no nested third-party archive helpers. The process has CPU, virtual memory, file size and descriptor limits. Server monitoring limits output bytes, entries and elapsed time. Child stdout and stderr are drained independently with bounded retention. Cancellation kills and reaps the child, while an abrupt Server exit triggers Linux parent-death handling. Startup removes stale private staging before serving requests. The normal upload operation tracks durable receipt, registration and cleanup.

The Server allows one installer analyzer or extractor at a time. Limits are 128 selected inputs, 32 GiB of copied input, 48 GiB of extracted output, 16 GiB per output file, 100,000 output entries, 1,024 UTF-8 path bytes and 64 path components. The child has 600 CPU seconds and 1.5 GiB address space. Individual analysis commands can run up to 15 minutes, extraction up to 20 minutes. Output consumption is checked during execution and again before registration. When an estimate is available, the free-space preflight reserves headroom for extraction, upload staging and CAS promotion. Source copy checks for cancellation and a bounded input snapshot. An unavailable extractor or sandbox returns `installer_unavailable`. Other ingestion modes use their existing runtime requirements.

If installer analysis fails, confirm that all original volumes share the selected setup's name and are complete, and retry on a supported Linux server with enough free space. After cancellation or a source change, perform a new analysis and use a new key. For a connection interruption with unchanged sources, retry the same import request and key. Large watched folders work best when the complete package has finished copying before analysis begins.

The synthetic checks use pinned and hash-verified [innospect test packages](https://github.com/ATRAPSLLC/innospect/tree/2e286a43d30cc4a350e02cf45713552b771b56d4/tests/samples). The format and backend capabilities are documented by [innoextract](https://constexpr.org/innoextract/).

### Installation proposal

Analysis previews installation components from bounded reads of selected extracted files.
The import checks the analyzed input hashes and reruns discovery on the staged tree
before registering it. The proposal never runs software and does not filter the
extracted payload. Evidence and publisher choices remain in the installer source declaration.
The release manifest carries the base layout, accepted launch entry point, enabled
executable prerequisites and confirmed fixed or bundled localization or explicit unknown.
The publisher can enter a confirmed application language in the Portal independently of
installer UI languages or language-tagged files.

Recognized EXE packages are enabled by default. The fallback order is DirectX, Visual
C++ x86, Visual C++ x64, PhysX and OpenAL. This is App Depot policy. Original installer
ordering and command-line arguments are carried as source observations when recoverable and are never imputed from package recognition. Identical self-contained packages
use a single installer. Ambiguous alternatives, MSI packages and unclassified helpers
stay outside the executable sequence. They remain in the recovered payload. Launch
suggestions can use an unambiguous GOG primary game file task with a verified PE header,
or a single plausible executable when no primary game task is available.

A bounded read of the package's GOG metadata may recover reported application
language tags or source setup observations. Tags describe vendor metadata without
establishing the packaging mode. A publisher can confirm fixed or bundled packaging
before import. Selectable language overlays can be mapped in Installation Configuration
after import. Source script observations preserve the order, literal argument text and
conditions of recognized declarations for review when present. Elevation, registry
writes and vendor-specific conditions have no automatic V1 execution mapping.
