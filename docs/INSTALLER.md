# Installer

Installation happens in the browser, on the product's own address. A fresh system starts with only HAProxy, the Next.js frontend and the `installer` service. Every page then leads to `/install`, whose landing page asks for the **installation token**. The wizard asks everything else, sets up the database and the API server, and hands over to the console. No installer command in a terminal, no hand-edited files. Korean, English, Japanese; look and controls as in docs/UI.md.

```
browser → HAProxy ┬ /install, pages → web (Next.js)
                  ├ /api/install    → installer (Rust, only until installed)
                  └ /api            → cctv-server (started by the installer)
```

Steps, in this order, with back/next and a step list:

The wizard is itself reached over HTTPS on port 443 from the first start: the certificate is set up before the wizard opens (the Tailscale name when tailscaled is present and logged in, else self-signed with its fingerprint printed next to the token). The address the wizard is opened at becomes `public_url`; the done step shows it.

1. **Landing**: product name, language, the choice between **new installation** and **reinstall with existing data** (each with a line on what it does), and the field for the installation token, all on the one page. The choice can be changed by coming back. A right token opens the wizard session and shows the host check: camera, video encoder, free space, earlier installation. Blocking problems say how to fix them. A wrong token shows an error in place.
2. **License**: full MIT text from LICENSE; next only after agreeing.
3. **Data directory**: where recordings and snapshots go. Directory picker with disks and free space, new folder, write test.
4. **Database directory**: where PostgreSQL keeps its files. Same picker. Not inside the data directory, or the reverse; must be empty or an earlier database of this product. Prefer a local SSD and warn on network or removable disks.
5. **Administrator**: user name, and the password in a modal, entered twice, min 10 characters.
6. **Done**: on a new installation first the **recovery key**, to copy or download, with a tick that it is stored; progress of each action with readable errors and retry while it works, then the address to open, where files are, how to start, stop and update. Two-factor setup is suggested, camera choice follows in the admin screen.

Nothing on the host changes before the administrator step is confirmed, which shows a summary first. Then: directories, generated configuration, database, API server, `cctv-server provision`, health check. Every action is repeatable: running it again after a failure continues, and never overwrites an existing database, key or footage.

`cctv-server --config <file> provision` reads `{"username","password","data_dir"}` as JSON from stdin, creates the first administrator and sets `storage.data_dir`; it refuses when an administrator exists. For reinstallation: `inspect` (what a database, backup or data directory holds, as JSON, changing nothing), `restore` (backup into an empty database), and `adopt` (JSON on stdin: `data_dir`, optional `recovery_key` or `drop_encrypted:true`, administrator sign-in or reset; remaps the location and pauses retention). The password never touches disk, arguments, environment or logs.

## Reinstalling with existing data

For a new machine or system disk with the footage brought along. Same steps; what differs:

- **Data directory**: pick the old one. The wizard recognises it by its marker file and shows what it found: period and size of the footage, database backups, version. Choosing such a directory under "new installation" offers to switch instead of starting over in it.
- **Database directory**: the wizard names the sources it can use and picks the best:
  1. the old PostgreSQL directory, if brought along, shut down cleanly or recoverable, and of the same major version; used in place
  2. otherwise the newest intact backup in `<data_dir>/backup/`, restored into a new directory
  3. otherwise footage only: recordings are indexed again from the files. Passages, people, settings and accounts are lost, and the wizard says so before going on.
- **Recovery key**: asked for here when the database holds encrypted data, checked at once against it. Without it, going on is possible after a clear warning: face data and two-factor secrets are erased, people keep their names and history and must be enrolled again.
- **Administrator**: sign in with an existing administrator, or set a new password for one; the installation token proves access to the host. Only case 3 creates a new one.
- The database must not be newer than the program. Older ones are migrated after a backup.
- Paths may differ from the old machine: the storage location is found by its marker id and gets its new path. Settings that do not fit this host (camera, encoder) are reported and chosen again in the admin screen.
- Files owned by another user id: the service runs with that id where possible (never root); otherwise the wizard asks before changing ownership.
- **Retention is paused** after a reinstall, because old footage would otherwise be deleted at the first start. The console shows how much would go and when, and an administrator resumes it.
- Restored recordings are checked against their stored SHA-256 in the background, at low priority; the result is shown.

Existing data is never modified before the summary is confirmed.

## Token

128 random bits in readable groups, made on first start, shown in the installer service's log (`docker compose logs installer`, or the journal) and valid until installation ends. Entered on the landing page only, never part of a URL. Attempts are throttled; success gives an HttpOnly SameSite=Strict session cookie. Without it `/api/install` reveals nothing but whether installation is pending.

## Deployment

`docker compose up -d --build` builds every image (the server from `Dockerfile`, the console from `web/Dockerfile`), pulls PostgreSQL and HAProxy, and starts a fresh system; the installer itself never builds or pulls. Plain `docker compose up -d` brings an installed one back. The installer finds user, device groups and time zone itself. Its container needs the Docker socket and the host's file tree, which amounts to root on the host; therefore it exists only until installation ends, is reachable only through HAProxy on loopback, then stops for good, loses its access and refuses to run again on an installed system. The systemd type follows the same steps with an `installer` unit.
