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
- both presets and custom decimal-hour commands using the same authenticated API;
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

The sandbox used during initial development had no usable Chromium executable;
its browser download was denied by the network. The suite was subsequently run
in [GitHub Actions run 49200752499](https://github.com/PME26Elvis/gpu-burn-rs/actions/runs/49200752499)
on commit `97639ee27cc6f2e6c4ef3eafd5ea3c8def875b0a`: all six UI tests and the
real-service integration test passed. All seven theme screenshots and the
optional-tools screenshot in its `browser-test-results` artifact were inspected.
The screenshots use fixture history, not measured device work. Actual CUDA
hardware validation is a separate test stage.

## UI behavior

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
