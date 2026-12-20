# Herdr → Wells acceptance checklist (F51)

Run this on your own Mac, with your real Herdr setup, to decide whether Wells can replace
Herdr for you. Nothing here has been run on a real machine by the Wells developers: the
results section is empty until you fill it in. Design and limits: ADR-0045 and
[`herdr-migration.md`](./herdr-migration.md).

What the import never does:

- It never changes anything under `~/.config/herdr-core` or `~/.config/herdr-app`.
- It never moves live terminals: programs running in Herdr keep running there.
- It never overwrites a Wells template, preference or shortcut you already have unless you
  pass `--overwrite` (or tick Overwrite in Settings), and then it keeps the old copy for undo.

## 0. Before you start

- [ ] Wells.app is installed and has been opened at least once (this creates the shared
      layout that imported Spaces are added to).
- [ ] `wells server status` reports the daemon running.
- [ ] Optional safety copy of your Wells settings:
      `cp -R ~/.config/wells ~/wells-config-before-herdr`
- [ ] Optional fingerprint of Herdr's files, to prove later that they did not change:
      `find ~/.config/herdr-core ~/.config/herdr-app -type f -not -path '*/data/*' -print0 | sort -z | xargs -0 shasum > ~/herdr-before.sha`
- [ ] Save your Herdr Spaces (read-only; Herdr must be open):
      `herdr-app ls > ~/herdr-spaces.json`

## 1. Dry run

```sh
wells migrate herdr --spaces-from ~/herdr-spaces.json
wells migrate herdr --spaces-from ~/herdr-spaces.json --json > ~/herdr-plan.json
```

- [ ] The plan starts with the note that live terminals are not migrated.
- [ ] Every template, setting, shortcut and Space you care about is listed, each with a status.
- [ ] Nothing was written: `ls ~/.config/wells` and Settings look the same as before.
- [ ] Items you expected to import but that show `unsupported`: write them down below.

## 2. Apply

Quit Wells.app first, or use Settings › Workspace › Import from Herdr… inside the app
(otherwise an open app may later save its old shortcuts over the imported ones).

```sh
wells migrate herdr --spaces-from ~/herdr-spaces.json --apply
```

- [ ] The output lists what was applied and where the journal is.
- [ ] `wells template ls` shows the imported templates; `wells template run <name> "<task>" --bg`
      starts the right agent with the template text and your task.
- [ ] Wells.app shows the imported Spaces, each on the right folder.
- [ ] Imported shortcuts work (Settings › Shortcuts shows them; no conflict warning).
- [ ] Imported font / font size / sound setting are visible in Settings › Appearance.
- [ ] Herdr still works exactly as before, and its files are unchanged:
      `find ~/.config/herdr-core ~/.config/herdr-app -type f -not -path '*/data/*' -print0 | sort -z | xargs -0 shasum | diff ~/herdr-before.sha -`
      prints nothing (Herdr itself may rewrite its own bookkeeping files such as
      `view.json` while it runs; differences there are not from Wells).

## 3. Use it for a while

Do your normal work in Wells for a few days. Note anything you had to go back to Herdr for.

- [ ] Starting agents from templates
- [ ] Parent/child agents, `wells supervise`, notes to the parent
- [ ] Spaces and tabs for your projects
- [ ] Shortcuts you rely on
- [ ] Remote machines (remote Herdr Spaces are not imported; set them up with `wells machine`)

## 4. Roll back

```sh
wells migrate rollback
```

- [ ] Imported templates are gone, preferences and shortcuts are back to what they were before
      the apply (byte for byte), and imported Spaces without running sessions are removed.
- [ ] Anything reported as `kept` was changed by you after the import or still has sessions;
      decide per item, then `wells migrate rollback --force` if you want the pre-import copies.
- [ ] `diff -r ~/wells-config-before-herdr ~/.config/wells` shows only files you changed
      yourself (for example `layout.json`).
- [ ] Herdr fingerprint still matches (same command as in step 2).

## 5. Results

Fill this in; it is the actual acceptance record for F51.

| Date | Wells version (`wells --version`) | Herdr versions (`hc -V`, `herdr-app --version`) |
| --- | --- | --- |
| | | |

| Step | Result (pass / fail / partial) | Notes |
| --- | --- | --- |
| 1. Dry run | | |
| 2. Apply | | |
| 3. Daily use | | |
| 4. Rollback | | |

Items reported `unsupported` that you need:

-

Anything that made you go back to Herdr:

-

Decision (replace Herdr / keep both / not yet):
