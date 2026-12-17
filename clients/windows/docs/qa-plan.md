# Freefall for Windows: system QA plan

Executable verification of [acceptance.feature](acceptance.feature) against an
integrated build. Every case names its environment, preconditions, test data,
ordered actions, expected observable results and cleanup. "Automated" cases
run in CI on every pull request; the job and test that execute each one are
named so a result can be traced from requirement to evidence. A failed or
blocked case is reported as such with its reason, never as passed.

## Environments

| ID | Environment | Where |
|----|-------------|-------|
| E1 | `windows-latest` GitHub runner, interactive desktop session, pinned Rust toolchain, Python 3.12 with the brain installed (`FREEFALL_PYTHON`) | CI job `rust-windows` |
| E2 | `windows-latest` GitHub runner with WiX 5 and Python 3.13 | CI job `msi` |
| E3 | Linux or macOS developer machine, pinned Rust toolchain | `make ci` |
| E4 | Windows 10/11 x64 physical or virtual desktop with a microphone | manual release check |

## Traceability

| Case | Feature rule | Executed by | Evidence |
|------|--------------|-------------|----------|
| QA-01 | Disclosure before anything leaves | `e2e_windows::freefall_app_cli_renders_and_self_tests` (E1), `Freefall` bin unit tests (E3) | CI log, `result.json` |
| QA-02 | Password fields | `exec_parity`, `secure_mask` unit tests (E3); `e2e_windows::secure_field_mask_blacks_out_the_fixture_password` (E1) | CI log |
| QA-03 | User stays in control | `e2e_windows::the_hooks_see_the_users_escape_twice_and_ignore_the_agents`, `overlay_parity` (E1, E3) | CI log |
| QA-04 | Covering windows and own pill | `background::tests::overlay_pill_and_drawing_rects_feed_the_shared_click_stack` (E3), `freefall-windows hit` (E1) | CI log |
| QA-05 | Open, copy, select-all | `exec_parity`, `e2e_windows::open_target_and_clipboard_round_trip` (E1) | CI log |
| QA-06 | UI shots Light and Dark | `e2e_windows::freefall_app_cli_renders_and_self_tests` (E1), visual review (E3) | PNG set, review notes |
| QA-07 | Drawing shots | `subcommands` unit tests (E3), `freefall-windows draw-shots` (E1) | PNG set |
| QA-08 | Installer | `msi` job: `check_msi.py tables`, `check-msi.ps1` (E2) | CI log |
| QA-09 | Desktop launch, tray, voice | Manual (E4) | Recorded checklist |

## Cases

### QA-01 Self-test proves the disclosure gate (automated)

- Environment: E1 (also E3 when a brain Python is available).
- Preconditions: `FREEFALL_PYTHON` points at a Python with the brain installed; no brain listens on the chosen port.
- Test data: none (Demo model, isolated temporary settings).
- Actions:
  1. Build the workspace: `cargo build --locked --manifest-path clients/Cargo.toml -p freefall-windows`.
  2. Run `Freefall.exe --self-test <tmp>`.
- Expected: exit code 0; `<tmp>/result.json` has `"ok": true`, `"disclosure_gate_held": true`, `"platform": "windows"`; `<tmp>/brain.log` exists; three PNGs exist.
- Cleanup: delete `<tmp>`; the self-test stops the brain it started.

### QA-02 Password fields are masked and hold frames (automated)

- Environment: E1.
- Preconditions: the Win32 fixture app (`freefall-fixture.exe`) is running with its password field holding the fixture secret.
- Test data: the fixture secret string compiled into the test.
- Actions:
  1. Read the fixture's UI Automation tree in Private mode.
  2. Capture a frame of the fixture window.
  3. Apply `SecureFieldMask` with the password rects found by the scan.
- Expected: the password field rect is found; every pixel inside it is `0xFF000000` after masking; no element value in the tree equals the secret; focusing the password field yields hold reason `passwordField`.
- Cleanup: the fixture process is killed by the test's drop guard.

### QA-03 Esc twice and the injection guard (automated)

- Environment: E1.
- Preconditions: low-level keyboard hook installed by the test.
- Actions: post two Esc presses tagged as the agent's input, then two untagged presses.
- Expected: the agent's tagged presses are ignored; the user's two presses within one second produce `KillAll`.
- Cleanup: hooks removed on test exit.

### QA-04 Covering windows and the confirmation pill (automated)

- Environment: E3 (unit), E1 (`freefall-windows hit X Y`).
- Actions: publish a pill rect and a drawing card rect to the shared `OwnWindows` registry; build a click stack with the target app behind them; hit-test points under the pill, under the card and on the bare target.
- Expected: points under the pill and the card are not the target (refused as `off_target_window`); the bare point is the target; wire errors never contain another app's title.
- Cleanup: the registry rects are cleared.

### QA-05 Open, copy and select-all (automated)

- Environment: E1 and E3.
- Actions:
  1. Plan `open` for `https://example.com`, `javascript:alert(1)` and a spoken folder name (`documents`) in Background, Drive and Guide modes.
  2. Put a valid PNG on the clipboard through the copy path and read it back.
  3. In the fixture's Name field: select all, verify the selection, replace with new text and read back.
- Expected: `https` plans an open without focus change in Background; `javascript:` is `open_scheme_refused`; Guide is `guide_mode`; the clipboard exposes PNG and `CF_DIB`; the field reads exactly the new text, and a changed field yields `replacement_unverified`.
- Cleanup: clipboard emptied; fixture killed.

### QA-06 UI shots in Light and Dark (automated + visual review)

- Environment: E1 (automated), E3 (visual review).
- Actions:
  1. For each surface `popover`, `onboarding`, `settings`, `history`, `overlay`, `disclosure` and each theme `light`, `dark`: run `Freefall.exe --shot <surface> --theme <theme> --out <tmp>/<surface>-<theme>.png`.
  2. Run `Freefall.exe --render-onboarding <tmp>/onboarding`.
  3. A reviewer opens every PNG.
- Expected: every command exits 0; every file starts with the PNG signature and has a non-zero IHDR size; the onboarding folder holds 30 PNGs; the reviewer confirms the macOS layout (sizes in the spec, Canopy palette, readable text) in both themes, including all seven Buddy states and the confirmation pill in the overlay shot.
- Cleanup: delete `<tmp>`.

### QA-07 Drawing shots (automated)

- Environment: E1 and E3.
- Actions: run `freefall-windows draw-shots <tmp> --theme both`.
- Expected: 30 PNGs (15 scenes, Light and Dark), each 1920x1200.
- Cleanup: delete `<tmp>`.

### QA-08 Installer round trip (automated)

- Environment: E2.
- Actions: `build-msi.ps1 -HostPython python`; `check_msi.py tables <msi>`; `check-msi.ps1 -Msi <msi>` (install, check, uninstall).
- Expected: the MSI tables list the launchers, `bin\Freefall.exe`, the Start menu entry and PATH; after install Apps and features lists Freefall, the brain answers, `freefall doctor` runs; after uninstall the program folder and shortcuts are gone.
- Cleanup: performed by `check-msi.ps1`.

### QA-09 Desktop launch, tray and voice (manual)

- Environment: E4.
- Preconditions: a fresh Windows account; microphone available.
- Actions:
  1. Install the MSI and launch Freefall from the Start menu.
  2. Complete onboarding with the Demo model.
  3. Click the tray icon; type "show me a dry run" in the popover.
  4. Hold the push-to-talk shortcut and speak; release.
  5. Launch Freefall a second time from the Start menu.
  6. Quit from the tray menu.
- Expected: no console window flashes; the tray shows the Drop icon with an orange dot while active; the dry run appears in the popover and in History with the six-clock bars; the microphone opens only while the shortcut is held; the second launch reopens the existing popover instead of starting another instance; quitting stops the brain the app started.
- Cleanup: uninstall the MSI.
