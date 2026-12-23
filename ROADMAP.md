# Particle Roadmap

Particle is a reliable, extensible Minecraft launcher powered by Elemental. The roadmap prioritizes a dependable daily workflow, then adds instance management, content discovery, and platform features.

## Product priorities

1. A failed launch should be understandable and recoverable.
2. Every important action should be safe to retry without corrupting an instance.
3. Global defaults should work for beginners while instance overrides remain available for advanced users.
4. The launcher should manage the complete instance lifecycle from installation to repair and backup.
5. Network-dependent features should remain usable with mirrors, proxies, retries, and visible progress.

## Current foundation

- Microsoft, Yggdrasil, and offline account login
- Loopback authentication server for offline and local Yggdrasil accounts
- Local skin and cape management
- Skin and cape preview
- Version browsing for vanilla and common loaders
- Vanilla and loader instance installation
- Instance inspection, launch, and removal
- Java runtime detection and pinned paths
- Configurable download parallelism
- Launch session logs with sensitive argument redaction and log rotation
- English and Chinese UI

## 0.1 — Reliable daily driver

Goal: launch vanilla and modded instances reliably without another launcher.

### Compliance and first run

- [x] First-run EULA acceptance gate before installing or launching
- [x] Link to the official Minecraft EULA
- [x] Persist acceptance per user
- [ ] Explain authentication and third-party service choices before use

### Launch profiles

- [x] Heap size with `-Xms` and `-Xmx`
- [x] Extra JVM arguments
- [x] Extra game arguments
- [x] Window size
- [ ] Global defaults with per-instance overrides
- [ ] Account selection per instance
- [x] QuickPlay for a server, world, or Realm
- [x] Launch profile validation before starting the game

### Instance management

- [x] Rename an instance
- [x] Duplicate an instance
- [x] Open the instance folder
- [x] Show instance path, version, loader, Java runtime, and disk usage
- [x] Search instances
- [x] Sort by name, game version, loader, and last launch time
- [x] Record the last launch time and result
- [x] Verify and repair instance files
- [x] Prevent duplicate or conflicting installation jobs

### Downloads and runtimes

- [ ] Mirror selection with BMCLAPI and other providers
- [x] Proxy settings
- [x] Timeout and retry settings
- [x] Retry failed files without restarting the whole installation
- [x] Cancel active downloads safely
- [x] Automatic Java selection by Minecraft version
- [x] Java compatibility guidance for Java 8, 17, and 21

### Logs and diagnostics

- [x] Built-in launch log viewer
- [x] Live log tailing for the active session
- [x] Show process exit code and launch duration
- [x] Explain common Java, authentication, missing-file, and mod-loader failures
- [ ] Provide a launch diagnostics summary
- [x] Open the log and instance folders from the UI

### Accounts and skins

- [ ] Re-login flow for expired Microsoft tokens
- [ ] Rename local skins and capes
- [ ] Infer Classic or Slim when importing a skin
- [ ] Make official and local capes distinct in the UI
- [ ] Third-party authentication switch with authlib-injector disabled by default
- [ ] Warning and explicit confirmation before enabling third-party authentication

## 0.2 — Instance and local content management

Goal: make each instance easy to inspect, customize, repair, back up, and share. Content discovery, dependency resolution, and artifact installation should use Elemental capabilities when they become available.

### Content directories

- [ ] List `mods`, `resourcepacks`, `shaderpacks`, and `datapacks`
- [ ] Import content from local files
- [ ] Remove content
- [ ] Enable and disable content with per-instance state
- [ ] Show file size, version, source, and last update time
- [ ] Detect duplicate files
- [ ] Keep disabled content outside the active game directories
- [ ] Read content metadata exposed by the upstream content layer
- [ ] Show content changes before applying an update

### Upstream content integration

- [ ] Integrate Elemental's Modrinth support when available
- [ ] Integrate Elemental's CurseForge support when available
- [ ] Use upstream version and loader compatibility checks
- [ ] Use upstream dependency resolution
- [ ] Use upstream conflict detection
- [ ] Use upstream download and installation transactions
- [ ] Expose upstream update plans in the Particle UI

### Modpacks

- [ ] Integrate Elemental's `.mrpack` support when available
- [ ] Integrate Elemental's CurseForge modpack support when available
- [ ] Integrate Elemental's FTB modpack support when available
- [ ] Export an instance through an upstream modpack writer
- [ ] Preserve user files during upstream modpack updates
- [ ] Show upstream modpack changes before applying an update

### Particle-owned content experience

- [ ] Provide per-instance enable and disable state
- [ ] Provide safe removal with a confirmation step
- [ ] Provide content search and filtering
- [ ] Open the source page or local file location
- [ ] Keep UI state separate from upstream artifact and dependency logic

### Instance safety

- [ ] Create and restore instance backups
- [ ] Create named snapshots before content updates
- [ ] Export an instance with selected user data
- [ ] Detect and explain partial installations
- [ ] Recover interrupted installations

## 0.3 — Worlds and player workflow

Goal: manage the files players use after the game has been installed.

- [ ] World list and world folder management
- [ ] World backup and restore
- [ ] Server list management
- [ ] Add, edit, remove, and launch saved servers
- [ ] Screenshot browser
- [ ] Open screenshots in the system viewer
- [ ] Import instances from other launchers
- [ ] Detect common launcher layouts during import
- [ ] Migrate instances without losing saves, options, or servers

## 0.4 — Platform and extensibility

Goal: keep Particle maintainable as its ecosystem grows.

- [ ] Launcher version checks
- [ ] Launcher self-update
- [ ] Configuration backup and restore
- [ ] Multiple storage roots
- [ ] Portable mode
- [ ] Plugin or integration API for content providers
- [ ] Optional cloud synchronization for launcher metadata
- [ ] Import and export launcher preferences
- [ ] Structured diagnostics bundle for issue reports

## Upstream prerequisites

These items belong in Elemental or a shared upstream content crate before Particle implements a full content marketplace.

- [ ] Typed content model for mods, resource packs, shader packs, and modpacks
- [ ] Modrinth and CurseForge catalogs
- [ ] Modpack manifests and file resolution
- [ ] Dependency graph resolution
- [ ] Minecraft version and loader compatibility checks
- [ ] Conflict detection
- [ ] Resumable content download sessions
- [ ] Transactional install, update, rollback, and recovery
- [ ] Content provenance and license metadata
- [ ] Stable APIs for update plans and install progress

## Quality gates for every release

- [ ] Existing configurations load without migration errors
- [ ] Failed network operations leave consistent local state
- [ ] Retrying an operation is safe
- [ ] Secrets never appear in logs
- [ ] User-visible errors include the affected instance or file
- [ ] Changed workflows have targeted smoke coverage
- [ ] English and Chinese strings are updated together

## Deferred

- 3D skin rendering
- Hosting modpacks inside Particle
- A built-in social feed
- Downloading and managing Java runtimes
- Mandatory free-space preflight before installation
