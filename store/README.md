# Store catalog

The official catalog is published as UTF-8 JSON from the Server repository. A reviewed commit to main publishes store/v5/catalog.json and store/v5/recipes together. Git history provides immutable publication revisions. An update within an already selected channel takes effect on catalog refresh. Server administrators use Store → Refresh catalog to retrieve the current recipes.

Set APP_DEPOT_STORE_SOURCE to a trusted HTTPS directory to select another publisher. The default is https://raw.githubusercontent.com/viktorliho/app-depot-server/main/store/v5. Selecting a publisher authorizes it to supply upstream locations and preparation instructions. Use a source you control or trust. Source identity scopes observations. The authenticated HTTPS index pins the exact bytes of each recipe by SHA-256. An index contains at most 128 entries. The Server rejects incompatible catalogs, catalog rollback, changed recipes without a revision increase and conflicting content at the same generation, and retains the last successful snapshot across restarts.

The original store/catalog.json and its sibling recipe files are the frozen generation served to v0.6.0. The v2 publication stays available to Servers through v0.8.1. Server v0.11.0 uses the v5 channel for Cloud Saves v2. The publication directory versions the catalog channel. It still uses StoreCatalogV1 and StoreRecipeV2.

## Publishing recipes

Work in store/v5. Use store/v5/schemas/catalog.json and store/v5/schemas/recipe.json (JSON Schema 2020-12). For a new recipe, choose a unique ID, write recipes/ID.json, and add that file's SHA-256 to the index. For an edit, increment the recipe revision and replace its digest. Increment the index generation for every publication. Install Python jsonschema and run python3 store/validate.py before committing. Run app-depot-server validate-store store/v5 with the target Server binary to check semantic compatibility offline. Publish all changed files together. A refresh racing a Git update may fail a digest check and can be retried.

StoreRecipeV2 is independent of the Derived Applications RecipeV1 contract. Each recipe identifies one logical product. Its builds array contains unique OS/CPU targets. Each build selects shared or target-specific components by name, gives its own version, preparation steps, required files and launch entry point. Optional native header validation checks the selected launch executable against the target. The [Unreal Gold recipe](v5/recipes/org.oldunreal.unreal-gold.json) shows how Linux, Windows and macOS builds share a base disc. The approved development-stage change retires single-platform Store observations. Previously published library content remains available. Its upstream field cites the publisher, rights records the acquisition and distribution conditions, and availability controls whether acquisition is enabled. App Depot manages self-hosted personal software libraries. Each Server acquires files directly from legitimate upstream sources. The catalog publishes recipes and metadata only. App Depot grants no additional rights to acquire, use or redistribute software. Operators are responsible for acquisition, storage, use and subsequent distribution under applicable terms.

Contributors mark a verified, technically supported upstream acquisition path available. Use reviewRequired to withhold acquisition while the source or preparation path needs review. Document licensing conditions and unresolved redistribution rights in rights independently of availability. Public downloads alone do not establish redistribution permission. Recipes must respect DRM, authentication, paid access and all upstream access requirements. Acquired Apps start Private. Administrators manage visibility using the existing App controls.

Each component specifies an HTTPS URL, byte size, SHA-256 and format. A component with discovery names an HTTPS JSON descriptor with version, bytes and sha256 for the same download URL. A github selector identifies an official repository and a unique release asset by filename prefix and suffix. An asset without a GitHub SHA-256 can use the catalog pin only when its URL and byte size match the reviewed component. Every download is checked against the resolved SHA-256. The observation records whether the expected digest came from GitHub or the catalog. The optional exclude substring filters out assets such as SDK builds. When previews is false, discovery selects the newest eligible release in up to four pages of eight releases. A static component uses the recipe pin.

Preparation supports raw files, ISO9660, ZIP, 7z and gzip- or bzip2-compressed tar. Ordered extract steps map a source prefix to a destination prefix. Filters support exact paths, ** for all descendants, directory/** and basename suffix patterns such as *.dll. A copy step duplicates a prepared file. unreal-uz decodes bounded UE1 redirect files. installshield-cab selects a named InstallShield group. Conflict policy is reject or explicit replacement of a regular file. Required regular files, launch executable and working directory are checked before import. The worker never runs downloaded game executables.

## Initial entries

The individual upstream pages linked in each recipe describe official full-game installation. The historic ISO, bonus-pack and Linux patch pins were verified against downloaded bytes on 2026-11-27. UT99 pins 469e stable. UT2004 pins 3374-rc3. The historical 3374-preview-23 component was also verified. The source pages do not establish permission for third-party distribution of prepared payloads. All three entries support acquisition into a private library.


### Acquisition and observation

Browse selects all available targets by default. Add to server creates a private App and a durable observation for each selected target. Adding another target reuses the App associated with this catalog source and recipe ID. Components are cached by verified SHA-256. Builds publish independently through ordinary Releases, Artifacts and installation declarations. Activity reports worker progress; an operation with an unknown work total remains indeterminate. My Store Apps provides the observation policy, manual checks, recipe adoption and access to the application workspace.

The DMG reader extracts a declared HFS+ subtree through sandboxed 7-Zip without mounting a volume. The Server writes regular files and preserves executable bits. It excludes the external Applications shortcut outside the bundle and rejects internal links. See [Tree Identity](../docs/tree-identity.md#future-relative-links).

Catalog refresh can adopt a verified Cloud Saves v2 template on existing Store Apps independently of acquisition. Customized declarations and expanded scopes remain available for review. See the [declaration and adoption contract](../docs/user-data.md).


A candidate GitHub selector can specify an exact `tag` or explicitly set `include_prereleases` when searching release pages. The optional `asset_template` is an exact filename with at most one literal `{tag}` substitution, in addition to the prefix and suffix checks. The release asset list excludes GitHub-generated source archives. The `tar.gz` format uses the same bounded streaming libarchive extraction as `tar.bz2`. These extensions require a Server that understands the fields and archive format. Files in `store/candidates/` are outside the active catalog.


### Classic DOOM 3 composition

The [example RecipeV1](examples/classic-doom3-dhewm3.recipe.json) targets a Linux x86_64 engine Tree and a separate Tree containing the classic patched retail base resources. In the Derived Release editor, bind resources to the local original App and exact Release and engine to the local dhewm3 component App. Choose an explicit association when a release has multiple Trees. The example maps only base/pak000.pk4 through base/pak008.pk4, preserving the engine support files and its executable mode. The resource layout of an offline installer must first be verified or prepared by an authorized import. BFG Edition and the optional Resurrection of Evil expansion are outside this example. No save-format compatibility is declared.

The candidate engine selector tracks the official Linux amd64 release asset. The 1.5.5 upstream release also lists Linux arm64 and Windows win32 archives. No macOS binary is listed for that stable tag. The candidate OpenRA recipe selects the Windows x64 portable Red Alert launcher; further game data can be requested by the game. The Endless Sky recipe selects the Linux x86_64 AppImage; the device needs a compatible AppImage runtime. Artifacts and a valid launch declaration do not establish successful graphical execution. Catalog publication requires a separately approved endpoint understood by the consuming Server. Preserve existing generations on their existing endpoints.

### Updating Cloud Saves for existing Store applications

On Server v0.11.0, open **Store → Refresh catalog**. The official v5 index at generation 7 supplies recipe revision 6 for Unreal Gold, Unreal Tournament GOTY and Unreal Tournament 2004 ECE. In **My Store Apps**, open each entry using **Open application → User Data → Store declaration → Compare current and proposed scope**. Review the Windows location, choose **Apply Store template** and confirm. This replaces the application's User Data groups, including local customizations, and preserves unrelated declaration fields. Repeating adoption of the same template is safe. New acquisitions receive the current template immediately.

This action operates on the existing application declaration. It does not queue artifact preparation or change installed releases. The per-build recipe adoption and upstream update buttons are separate actions. Refresh the client catalog after approval. Enabled accounts and installations with an applicable target receive the group through Automatic Enrollment. Existing opt-outs still apply.

| Application and logical source | Native Linux | Native Windows | Selected data |
| --- | --- | --- | --- |
| Unreal Gold · campaign/slots | install/Save | install/Save | Numbered Save{digits}.usa slots, excluding Save.tmp |
| UT99 · ladder/slots | gameHome/.utpg/System/User.ini | install/System/User.ini | UTMenu.SlotWindow, Saves[0] through Saves[4] |
| UT2004 · profile/ladders | gameHome/.ut2004/Saves | install/Saves | SP_*.uvx career files |

The Windows locations are intended for native Store builds. The UT99 file was observed on Windows. Gameplay writes and cross-platform loading require physical acceptance for all three games.
