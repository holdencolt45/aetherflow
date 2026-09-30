# Agent instructions: set up a keyboard in Aetherflow

For a user to hand to a coding agent, for example: "Follow
`docs/agent-keyboard-setup.md` to get my keyboard's function keys working."
The agent works out what the keyboard sends, makes Aetherflow forward it, and
records the result in `docs/keyboards.md`.

## Ground rules

- Survey the keyboard on the **host** machine, the one it is plugged into or
  paired with. Today that means macOS. Other hosts have no survey yet.
- Ask the user before doing anything that changes their machines. That
  includes restarting the service, installing a build, and editing
  `~/.ssh/config`. Reading logs is fine.
- The survey deliberately skips letters, digits and punctuation. Do not
  record or paste the user's typing, and never paste keys or pairing secrets.
- Do not claim a key works until you have pressed it and seen the effect on
  the client. Write "verified" only for keys you actually tested, and say so
  for the ones you didn't.
- Every key table lives in `aetherflow-platform/src/consumer.rs`. Do not
  duplicate numbers anywhere else.

## Steps

0. **Read `docs/keyboard-reference.md`** for the keyboard's brand. It holds
   unverified expectations from upstream sources; use them to know what to
   look for, never as proof that a key works.

1. **Identify the setup.** Ask which machine is the host, which is the
   client, and which keyboard. Check whether the keyboard is already in
   `docs/keyboards.md`. If it is, only test the rows marked "not yet" or "no".

2. **Survey.** On the host, run the service with `AETHERFLOW_KEY_SURVEY=1`
   (for the macOS LaunchAgent, add it to the agent's environment, restart,
   and remove it when done). Then ask the user to press each function-row key
   once, with Fn not held, then once with Fn held. Read the new lines from
   `service.log`
   (`~/Library/Application Support/com.aetherflow.aetherflow/service.log`,
   UTC timestamps). Keep the keyboard name, vendor ID, product ID, and the
   HID page and usage of each key.

3. **Classify each key.**
   - *Consumer page `0x0C` or Generic Desktop `0x01` usage:* a media or
     system key. Look it up in `ROWS` in `consumer.rs`. If it is there, it
     already forwards.
   - *Modifier or ordinary key combination* (for example Control + Command +
     Space): it already forwards as an ordinary chord. Nothing to add.
   - *Vendor page (for example `0xFF43`) or no event at all:* the keyboard
     handles it itself. Record it as not forwarded and do not invent a
     mapping.

4. **Add missing keys.** For a media key that is not in `ROWS`, add a `const`
   and a `row(...)` with the evdev (Linux), `NX_KEYTYPE_*` (macOS) and
   Windows `VK_*` values, using `None` where a platform has no such key. Take
   each number from `input-event-codes.h`, Apple's `ev_keymap.h` or the
   Windows `VK_*` list, not from memory. Add a test next to the existing ones
   in that file. If the wire value is above `0xFFFF`, older peers drop it,
   which is fine.

5. **Build and test.** Run `cargo test` and `cargo clippy` from the workspace
   root. Do not deploy without asking. After the user approves, install the
   build on both machines, press each key on the host, and watch the effect
   on the client (volume, brightness, playback). For a macOS host, the volume
   and brightness keys arrive as system-defined events, so also confirm they
   did not act on the host while control was on the client.

6. **Add a profile, only if needed.** Keyboards that send standard usages
   work with the Generic profile and need no entry. Add one to
   `aetherflow-platform/profiles/keyboards.toml` when the keyboard should be
   recognised by Auto or needs a key kept on the host (`skip_media`). Use
   the vendor and product ID and name from the survey's "input device
   attached" line. `cargo test -p aetherflow-platform` checks the file.

7. **Record it.** Add or update a section in `docs/keyboards.md`: name,
   vendor and product ID, connection type, survey date, and a table with
   columns Key, Printed, Sends, Forwarded. Use "yes, verified" only for keys
   you tested, and say "no" or "not yet" for the rest, with the reason.

8. **Report.** Tell the user which keys now work, which don't and why, and
   what you deployed. Put the changes on a branch and open a pull request
   that states plainly what was and wasn't tested. Do not merge it unless the
   user says to.

## Known gaps

- There is no Linux or Windows host survey command. On Linux read the raw
  events yourself (evdev on the keyboard's second interface, and its hidraw
  node for HID++ vendor keys), as was done for the G815.
- Search (Consumer `0x221`) and Do Not Disturb (Generic Desktop `0x9B`) are
  in the table but are not yet forwarded from the Mac host. Do Not Disturb
  has no key on any platform's tables.
- The picker (Settings, Keyboard) works on Mac and Linux hosts. Windows
  has no keyboard detection yet, so profiles have no effect there. On Linux
  only a profile with `direct = true` changes behaviour.
