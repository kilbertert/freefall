Feature: Freefall for Windows has 1:1 parity with the macOS desktop app
  Freefall.exe is the native Windows desktop app: tray icon, 360px popover
  command box, 720x700 onboarding, 700x520 settings, 780x520 history, the
  480x250 disclosure modal, the companion Buddy overlay and the guide drawing
  board. freefall-windows.exe is the terminal client with the same session,
  safety and privacy rules. Every scenario names an observable outcome for the
  user, the brain on the wire, or a file the app writes.

  Background:
    Given Freefall for Windows is installed from the MSI on Windows 10 or 11 x64
    And the bundled brain listens only on a loopback address

  Rule: Nothing leaves the computer before the user accepts the disclosure

    Scenario: The first run shows onboarding and holds frames until consent
      Given Freefall has never been onboarded on this Windows account
      When the user launches Freefall from the Start menu
      Then the 720x700 onboarding window opens on step "1 Agent"
      And no screen frame or audio chunk is sent until the share step is accepted
      And choosing "Skip" never passes the share or permissions gate

    Scenario: A new recipient asks for consent again
      Given the user accepted the disclosure for the Demo model
      When the user switches the provider to one that receives screen frames
      Then the 480x250 disclosure modal lists every recipient and what it receives
      And no frame leaves until the user presses Accept

    Scenario: The self-test proves the disclosure gate on a real brain
      Given an empty output folder
      When "Freefall.exe --self-test <folder>" runs
      Then it exits 0 and writes result.json with "ok": true and "disclosure_gate_held": true
      And the folder contains brain.log and three onboarding PNGs

  Rule: Password fields are never seen, drawn over, or typed into blindly

    Scenario: A focused password field holds frames
      Given the target app focuses a password field
      When the client would capture the next frame
      Then no frame is sent and the brain receives client.state frames_held "passwordField"
      And the overlay says "Paused: password field focused"

    Scenario: A visible password field is blacked out before encoding
      Given a password field is visible but not focused
      When a frame is captured
      Then the password field's pixels are solid black in the JPEG the brain receives
      And a drawing that overlaps the field is refused with draw_secure_field

  Rule: The user always stays in control of the desktop

    Scenario: Esc twice stops everything
      Given the agent is running a task in Drive mode
      When the user presses Esc twice within one second
      Then every held key and button is released and the task stops

    Scenario: The confirmation pill never approves on Return
      Given the brain asks to confirm a risky action with a 3 second countdown
      When the user presses Return while the pill is shown
      Then the action is not approved
      And clicks tagged with Freefall's own injected-input tag are ignored by the pill

    Scenario: A covering window blocks a Drive click without leaking its name
      Given Private Drive mode is bound to one app
      And another app's window covers the click point
      When the brain sends a click at that point
      Then the result is off_target_window
      And the error sent to the brain does not contain the covering window's title or app name

    Scenario: Freefall's own pill counts as a covering window
      Given the confirmation pill is on screen over the target app
      When the brain sends a click under the pill
      Then the click is refused with off_target_window

  Rule: Open, copy and select-all are verified, never assumed

    Scenario Outline: Open refuses unsafe targets
      Given the session is in <mode> mode
      When the brain sends open "<target>"
      Then the command result is <result>

      Examples:
        | mode       | target                 | result               |
        | background | https://example.com    | ok via workspace     |
        | background | javascript:alert(1)    | open_scheme_refused  |
        | guide      | https://example.com    | guide_mode           |
        | background | mailto:a@example.com   | ok via workspace     |

    Scenario: Copy puts a PNG on the clipboard
      Given the brain sends copy with a valid PNG under 12 MiB
      When the command runs
      Then the clipboard holds the image as PNG and CF_DIB
      And the result is ok with observed.via "clipboard"

    Scenario: Select-all then type replaces the text only when verified
      Given a text field holds "old text" in Background mode
      When the brain sends press ctrl+a and then type "new"
      Then the field reads exactly "new"
      And if the field changed in between the result is replacement_unverified

  Rule: Every desktop surface renders the macOS layout in Light and Dark

    Scenario Outline: A named UI shot renders
      When "Freefall.exe --shot <surface> --theme <theme> --out <file>" runs
      Then it exits 0 and <file> is a valid PNG of the <surface> surface

      Examples:
        | surface    | theme |
        | popover    | light |
        | popover    | dark  |
        | onboarding | light |
        | settings   | dark  |
        | history    | light |
        | overlay    | dark  |
        | disclosure | light |

    Scenario: All onboarding states render
      When "Freefall.exe --render-onboarding <folder>" runs
      Then the folder holds 30 PNGs: 15 onboarding states in Light and Dark

    Scenario: All drawing shapes render
      When "freefall-windows draw-shots <folder> --theme both" runs
      Then the folder holds 30 PNGs: 15 drawing scenes in Light and Dark

  Rule: The installer is complete and reversible

    Scenario: Install, launch and uninstall
      Given the MSI built by build-msi.ps1
      When it is installed with msiexec
      Then Apps and features lists Freefall with its version
      And the Start menu entry launches bin\Freefall.exe without a console window
      And "freefall doctor" reports the installed app and its readiness
      When it is uninstalled
      Then the program folder and Start menu entry are gone
