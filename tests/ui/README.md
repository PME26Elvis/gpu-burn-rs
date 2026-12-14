# Browser verification

The production UI consists only of `web/index.html`, `web/app.js`, and
`web/style.css`. npm and Playwright are development/test dependencies; they are
not required by people downloading the Windows release.

## Run

```sh
npm ci
npx playwright install --with-deps chromium
npm run test:ui
cargo build --locked
npm run test:ui:integration
```

`test:ui` serves the real static assets with the same strict CSP as the application,
then intercepts only `/api/` requests with explicit fixtures. It verifies:

- all-time decimal hours, local-midnight date conversion, equivalent RFC3339
  timestamps, and the selected-range download URL;
- default and custom duration profiles and decimal-hour commands using the same authenticated API;
- profile editing, validation, ordering, cancellation, reset, persistence, corrupt-storage recovery, and changes that do not affect active sessions;
- duplicate prevention and error messages without false success responses;
- seven theme variants, browser preference storage, and a 320px viewport;
- keyboard and pointer window controls, a fixed raster canvas, animation pause on
  close, and no side effects from opening decorative tools;
- an explicit simulation label, so test sessions are not presented as device work.

`test:ui:integration` starts the actual Rust executable in `--simulate` mode in a
fresh temporary data directory. It exercises the real HTTP/CSP path, detached
session behavior across a page reload, the stop route and exported history. It
never requests device work or accesses a user's existing history.

Use `SESSIONS_TEST_BINARY` to supply an alternate compiled binary. On a machine
with a supported preinstalled Chromium, `PLAYWRIGHT_CHROMIUM_EXECUTABLE` can select
its absolute path. Otherwise let Playwright install its pinned browser build.

The release CI runs the complete browser suite, including the real-service
integration test. See [GitHub Actions](https://github.com/PME26Elvis/gpu-burn-rs/actions)
for per-commit results and browser test artifacts. Screenshots use synthetic test
records, not measured device work. Physical CUDA hardware validation is a separate
stage.

## UI behavior

Duration profiles store integer minutes in browser-local preferences, with a maximum of 12 shortcuts and bounds of one minute through 720 hours. An editor draft is applied only on Save; changing preferences does not alter an existing session.

`start <hours>` accepts plain decimal numbers from one minute through 720 hours;
it rounds the duration to the nearest second. Commands are intentionally parsed,
never passed to a shell. `clear` clears only the in-memory transcript. Theme
preferences persist; the date range returns to All time when the page reloads.
The maximum of 80 transcript entries avoids unbounded UI memory growth.

Neural Flow is a synthetic visualization independent of session activity. It is
off by default, caches the static network, draws a fixed 720 × 320 Canvas 2D
surface at a 12 or 24 FPS target, and stops its timer when closed or the document
is hidden. `willReadFrequently` requests a software-oriented canvas; it is not a
promise that the browser or Windows compositor uses zero GPU resources.

Both tool panes are non-modal. Drag a title, drag a lower-right handle, use arrows
on the focused title/handle, or use the reset icon. Escape closes the uppermost
open tool. Positions last for the page lifetime and are clamped into the viewport.
