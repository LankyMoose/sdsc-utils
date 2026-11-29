# Browser/Home pivot — remaining DLC and packaging work

**Status:** in progress (phases 0–4 landed; phase 5 partial) ·
**Last verified:** 2026-11-30 (`ea74ac7`)
**When to read:** working on Store/optional-package install, the Home app
catalog, or CEF packaging. Current architecture is in
[shell.md](../agent/shell.md) and [browser.md](../agent/browser.md); do not
re-derive the landed phases.

## Already landed

- Home/Launcher/Browser are peer screens in one shell HWND; PS hides/resumes,
  Circle returns Home, auto-open targets Home.
- Browser is a standalone in-process window; CEF replaced Servo and is the
  default engine; the reader fallback is gone.
- The engine DLC/catalog path exists: versioned installs, `engine.json`,
  manifest/update state, cancellable installs, in-process attach, restart for
  in-place updates, deferred uninstall cleanup.

## Remaining

1. **Store API optional-package install.** Wire
   `RequestDownloadAndInstallStorePackagesAsync` with assigned product IDs;
   keep the existing resolver fallback for portable/dev installs.
2. **Sideload packaging.** Finish `AppInstaller`/`PackageManager` handling for
   the optional `BrowserEngine` package; validate the related-set load path.
3. **Partner Center submission.** Submit the optional package; verify Store
   install/update/uninstall on a clean machine.
4. **Generic app catalog.** Replace the Browser-specific catalog entry with a
   small `AppManifest` model only when a second managed app exists. Do not build
   a general app platform for one app.
5. **Packaging verification.**
   - Dummy native DLL in a related set loads via `LoadPackagedLibrary`.
   - Real CEF paths: `CefSettings` roots into the optional install;
     `user_data_dir` is writable outside the package; GPU/sandbox/`--type=`
     subprocesses are healthy under `runFullTrust`/`mediumIL`.
   - Optional-package install: pack both MSIXs and confirm the resolver finds
     `<package>/cef`.
   - Manual matrix: taskbar/Alt-Tab, toast-over-app, auto-open borderless vs
     exclusive-fullscreen, Home→app focus transfer, game-over-Home input.
   - Cloudflare interactive challenge renders and can be solved with a pad click.

## Do not regress

- One shell HWND; Home/Launcher/Browser are peers, not nested overlays.
- In-process Browser; no add-on process/IPC without a committed packaging need.
- Delay-loaded CEF: an engine-less install still starts and can install the
  engine in-process.
- Versioned DLC directory + pointer; never rename onto a locked `cef-engine\`.
