# Installer

Installation happens in the browser, on the product's own address. A fresh system starts with only HAProxy, the Next.js frontend and the `installer` service. Every page then leads to `/install`, whose landing page asks for the **installation token**. The wizard asks everything else, sets up the database and the API server, and hands over to the console. No installer command in a terminal, no hand-edited files. Korean, English, Japanese; look and controls as in docs/UI.md.

```
browser → HAProxy ┬ /install, pages → web (Next.js)
                  ├ /api/install    → installer (Rust, only until installed)
                  └ /api            → cctv-server (started by the installer)
```

Steps, in this order, with back/next and a step list:

1. **Landing**: product name, language, and the field for the installation token. A right token opens the wizard session and shows the host check: camera, video encoder, free space, earlier installation. Blocking problems say how to fix them. A wrong token shows an error in place.
2. **License**: full MIT text from LICENSE; next only after agreeing.
3. **Data directory**: where recordings and snapshots go. Directory picker with disks and free space, new folder, write test.
4. **Database directory**: where PostgreSQL keeps its files. Same picker. Not inside the data directory, or the reverse; must be empty or an earlier database of this product. Prefer a local SSD and warn on network or removable disks.
5. **Administrator**: user name, and the password in a modal, entered twice, min 10 characters.
6. **Done**: progress of each action with readable errors and retry while it works, then the address to open, where files are, how to start, stop and update. Two-factor setup is suggested, camera choice follows in the admin screen.

Nothing on the host changes before the administrator step is confirmed, which shows a summary first. Then: directories, generated configuration, database, API server, `cctv-server provision`, health check. Every action is repeatable: running it again after a failure continues, and never overwrites an existing database, key or footage.

`cctv-server --config <file> provision` reads `{"username","password","data_dir"}` as JSON from stdin, creates the first administrator and sets `storage.data_dir`; it refuses when an administrator exists. The password never touches disk, arguments, environment or logs.

Token: 128 random bits in readable groups, made on first start, shown in the installer service's log (`docker compose logs installer`, or the journal) and valid until installation ends. Entered on the landing page only, never part of a URL. Attempts are throttled; success gives an HttpOnly SameSite=Strict session cookie. Without it `/api/install` reveals nothing but whether installation is pending.

Deployment: `docker compose up -d` starts a fresh system, and plain `docker compose up -d` also brings an installed one back. The installer finds user, device groups and time zone itself. Its container needs the Docker socket and the host's file tree, which amounts to root on the host; therefore it exists only until installation ends, is reachable only through HAProxy on loopback, then stops for good, loses its access and refuses to run again on an installed system. The systemd type follows the same steps with an `installer` unit.
