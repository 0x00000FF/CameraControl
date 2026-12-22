# Installer

`./install` starts a small local web wizard and prints its address with a one-time token. It asks everything, then sets up and starts the whole system. Korean, English, Japanese; look and controls as in docs/UI.md.

Steps, in this order, with back/next and a step list:

1. **Landing**: what will be installed, language, install type (Docker Compose, or systemd when run as root), and a check of the host: Docker, camera, video encoder, free space, ports, earlier installation. Blocking problems say how to fix them.
2. **License**: full MIT text from LICENSE; next only after agreeing.
3. **Data directory**: where recordings and snapshots go. Directory picker with disks and free space, new folder, write test.
4. **Database directory**: where PostgreSQL keeps its files. Same picker. Not inside the data directory, or the reverse; must be empty or an earlier database of this product. Prefer a local SSD and warn on network or removable disks.
5. **Administrator**: user name, and the password in a modal, entered twice, min 10 characters.
6. **Done**: progress of each action with readable errors and retry while it works, then the address to open, where files are, how to start, stop and update. Two-factor setup is suggested, camera choice follows in the admin screen.

Nothing on the host changes before the administrator step is confirmed, which shows a summary first. Then: directories, generated configuration, images or units, database, `cctv-server provision`, health check. Every action is repeatable: running it again after a failure continues, and never overwrites an existing database, key or footage.

`cctv-server --config <file> provision` reads `{"username","password","data_dir"}` as JSON from stdin, creates the first administrator and sets `storage.data_dir`; it refuses when an administrator exists. The password never touches disk, arguments, environment or logs.

Security: listens on 127.0.0.1 (`--listen` for remote use), token required, checks Host and Origin, stops itself when finished or after 30 idle minutes.
