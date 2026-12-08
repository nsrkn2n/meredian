# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x (v0.1 "First Light") | Yes |
| Unreleased development builds | Best effort |

## Reporting a vulnerability

Please report security issues privately through GitHub's
[private vulnerability reporting](https://github.com/nsrkn2n/meredian/security/advisories/new).
Do not open a public issue for a suspected vulnerability.

Include:

- the Meredian version or commit;
- your compositor, distribution and session type;
- the interface involved (CLI, config file, D-Bus service, compositor protocol or GeoClue);
- a minimal reproduction and the impact you believe it has.

You should get an acknowledgement within a few days. We will agree on a disclosure timeline before
publishing a fix; please give us that window before disclosing publicly.

## Scope

Meredian runs as a user service in a graphical session. Its external surfaces are the command-line
interface, the TOML config file, the session-bus D-Bus service, the compositor's color-matrix
control protocol, and the optional GeoClue2 location lookup. Reports about those surfaces are in
scope. Bugs in the underlying compositor, GeoClue or a third-party night-light tool should go to
those projects; we will help redirect them.

## Out of scope

- Vulnerabilities that require the attacker to already control the user's session or account.
- The compositor's own implementation of `hyprland_ctm_control_manager_v1` or the niri fork.
- Pure feature requests without a security impact; use the issue tracker for those.
