# GeoClue2 authorisation, and why meredian ships a `.desktop` file

This document is the honest answer to "why does geoclue refuse me?", and it exists because
the usual advice about it is wrong in a specific, expensive way: **`[agent] whitelist=` in
`geoclue.conf` authorises agents, not applications.** A user who adds meredian to a whitelist
has edited a stanza that does nothing for meredian, and the denial they were trying to fix stays
exactly as it was. This document names all three real routes, says which one applies to which
thing, and records where configuration actually lives.

Everything below is measured against the GeoClue2 API and against this repository — not
inferred from the brief that produced the milestone roadmap. Where the roadmap's shorthand was
wrong, that is stated plainly rather than quietly corrected.

---

## 1. How GeoClue2 identifies an application

A client does **not** pass a desktop id to a constructor. There is no
`NewClient(desktop_id)` in GeoClue2, and any documentation that shows one is describing
GeoClue **0.x**.

The real sequence — the one `src/location.rs` implements, in this order — is:

1. `Manager.GetClient()` creates a client on first call and returns the same one thereafter.
2. The client's **`DesktopId`** is then set as a **property**, via `Properties.Set(..., "DesktopId", ...)`.
   It is an ordinary property read back like any other.
3. Geoclue resolves that property to the installed application file whose **basename** is the id.

So the identification is a **filename match**: a client that sends
`DesktopId = org.meredian.Meredian` is authorised exactly as far as an installed
`org.meredian.Meredian.desktop` is findable. `src/location.rs`'s constant is therefore the whole
contract:

```rust
pub const DESKTOP_ID: &str = "org.meredian.Meredian";
```

and `packaging/org.meredian.Meredian.desktop` is the file that satisfies it, installed to
`/usr/share/applications/`. **The shipped basename and the sent id are the same string**, and
`tests/location_desktop.rs` asserts it against the constant rather than a literal, so a rename on
either side is a test failure rather than a silent denial.

Because GeoClue looks for the file **where the XDG data directories say applications live**, it is
findable only when the package that installs it is installed. meredian's `packaging/control` names
`/usr/share/applications/org.meredian.Meredian.desktop` explicitly, and the daemon checks
discoverability itself at startup: if nothing matching the `DesktopId` turns up under
`$XDG_DATA_DIRS/applications`, `meredian run` prints one advisory line naming the file and pointing
here. That check is a diagnostic, never a gate — see §5.

---

## 2. The three authorisation routes

There are exactly three documented mechanisms, and they do different jobs. Anyone who tells you
"you need a whitelist entry" has merged two of them.

### 2.1 Agent-mediated authorisation — the normal desktop route

On an ordinary desktop, a **location agent** (the geoclue service's UI half — GNOME's
`gnome-shell`, elementary's agent, and so on) prompts the user. The agent decides, and geoclue
enforces its decision.

Without an agent on the system, there is nobody to answer the prompt, so `Start()` fails
immediately with `org.freedesktop.DBus.Error.AccessDenied`, carrying the agent's own words — for
example:

```
'redshift' disallowed, no agent for UID 1001
```

or, when an agent exists and refuses:

```
Agent rejected 'redshift' for user '1000'. Please ensure that 'redshift' has installed a valid
redshift.desktop file.
```

Both sentences come from geoclue itself. They are worth reading in full, because they name the
uid, the id, and — in the second case — the file geoclue was looking for.

### 2.2 Per-application bypass — what an unattended daemon relies on

An administrator can pre-authorise a specific application by its desktop id, in the **system**
configuration:

```ini
[org.meredian.Meredian]
allowed=true
```

That stanza is a decision about **one application**: the one whose desktop file is named
`org.meredian.Meredian.desktop`. It is the only route an unattended, windowless daemon can rely on,
because there is no user to answer a prompt on a machine whose daemon starts before anyone logs
in. It is also the route a person administering a headless box will want.

The documented entry also carries `system=` and `users=`: `allowed=true` is the grant,
`system=false` marks the application as *not* a system component, and an empty `users=` grants it to
every user while `users=1000;` restricts it to that uid. Read the measured shape rather than a
sketch — on the machine this repository was developed on, `/etc/geoclue/geoclue.conf` carries
per-application stanzas exactly this way: `[epiphany]`, `[firefox]` and `[gammastep]`, each with
`allowed=true`. Each is keyed by the *application's* desktop id, which is the same scheme §1
describes.

### 2.3 The agent whitelist — the route that does not apply to meredian

```ini
[agent]
whitelist=gnome-shell;io.elementary.desktop.agent-geoclue2;geoclue-demo-agent
```

The `whitelist=` key lists **agents** — the programs geoclue asks to make the decision on an
application's behalf. That list authorises **agents only**: geoclue consults it to decide whether
something is allowed to act as the user's decision-maker, and never consults it about an ordinary
client. The line above is measured on the development machine's own `/etc/geoclue/geoclue.conf`, and
every entry in it is an agent's well-known name — the GNOME shell, elementary's geoclue agent,
geoclue's own demo agent.

**It does nothing for meredian**, and it does nothing for any application. Adding
`org.meredian.Meredian` to that list changes no authorisation decision geoclue makes about
meredian — the client is not an agent, so the list never applies to it. This is correction **F3**
in `.planning/phases/05-location-auto-schedule/05-CONTEXT.md`, and it is recorded here because
the milestone roadmap's own pitfall register (P-18) names "documented `geoclue.conf`
`whitelist=`" as this phase's deliverable. That shorthand would have sent users to edit the one
stanza that cannot help them.

---

## 3. Where configuration lives — system-wide, and only there

GeoClue2 reads its configuration from exactly two places:

| Path | What it is |
|---|---|
| `/etc/geoclue/geoclue.conf` | the main configuration file |
| `/etc/geoclue/conf.d/*.conf` | drop-in fragments, read alongside it |

Both are **system-wide**. Editing them needs root, and that is deliberate: authorisation is a
machine policy, not a per-user preference, so there is no per-user file for it to live in.

Where several files set the same key, the drop-ins are read in alphabetical order, so a later
fragment (`90-local.conf`) overrides an earlier one (`50-defaults.conf`). ⚠️ The `conf.d` drop-in
directory arrived in geoclue **2.7.0**; on an older daemon only `/etc/geoclue/geoclue.conf` is
read, and a drop-in a user adds there is silently inert. If you are administering a machine whose
geoclue predates 2.7.0, put the stanza in the main file.

**There is no user-level configuration file.** `~/.config/geoclue.conf` is not read by GeoClue2,
and neither is the `~/.config/geoclue/geoclue.conf` spelling that turns up in forum posts.
The usual dead ends worth naming, so nobody loses an afternoon to them:

- `~/.config/geoclue/geoclue.conf` — **not read**. GeoClue has no per-user config at all.
- `~/.config/geoclue.conf` — **not read**, for the same reason.
- adding meredian to `[agent] whitelist=` — read, but it authorises agents (§2.3).
- a `.desktop` file in `~/.local/share/applications/` — real, and worth knowing: that IS an
  XDG data directory GeoClue searches, so a user-level install of
  `~/.local/share/applications/org.meredian.Meredian.desktop` satisfies the filename match just
  as the packaged `/usr/share/applications/` install does. What it does not do is grant
  authorisation; §2 still applies.

This document deliberately ships **no** `geoclue.conf` snippet to install. A package that
silently granted itself `allowed=true` would work around a broken desktop-auth setup, which
upstream discourages; the bypass is a machine-local administrative decision, so it is described
here and left to whoever owns the machine.

---

## 4. Diagnosing: two different failures, never from a missing signal

**A denial and a silence are different conditions, and they are diagnosed differently.** This is
correction **F4** in `05-CONTEXT.md`, and it is the reason the roadmap's "geoclue fails silently"
is too coarse to act on.

| What you observe | What it means | Where to look |
|---|---|---|
| `Start()` returns an error, immediately | **Denial.** Geoclue refused the client and said why — the error text names the id, the uid, and often the file it wanted | the error's own words, then §1 (is the `.desktop` installed?) and §2 (which route is configured?) |
| `Start()` succeeds; `Location` stays `/`; no `LocationUpdated` ever arrives | **Not denial.** Permission was granted and no fix has arrived: no source is enabled, the agent has not prompted, or the provider has nothing to report yet | §2.1 (is there an agent?), geoclue's own sources, and `meredian status` |

The rule that follows: **never diagnose from a missing signal alone.** A successful `Start()`
followed by no fix is not evidence about authorisation, and an authorisation failure never looks
like silence — it arrives as an error with an explanation attached. Treating the second as the
first sends you editing `geoclue.conf` for a problem that was never a permission problem.

---

## 5. What meredian does when none of it works

meredian's geoclue path is **advisory and never blocking** (LOCATION-5, LOCATION-10). In every
failure above, the daemon:

- stays up — nothing about geoclue's refusal is fatal to the daemon;
- warns **once** per failure run, and backs off exponentially (5 s → 30 min) rather than hammering
  the bus;
- keeps scheduling from **manual times**, which do not depend on location at all.

So a machine with no geoclue, no agent and a dead provider still dims on schedule. The automatic
path adds sunrise/sunset precision; it never removes the floor the manual path already provides.

If the problem is specifically the missing `.desktop` file, `meredian run` says so at startup with
one line naming `org.meredian.Meredian.desktop`. Install the package that ships it — or place the
file in `~/.local/share/applications/` — and the filename match of §1 is satisfied; authorisation
then depends on §2 as usual.

**See also `meredian status`** — Phase 5 ships the location block there, which will report the
source, the coordinates' quality, and the age of the last accepted fix. Until that lands, the
startup advisory and the backoff's first warning are the whole of the on-machine diagnosis.
