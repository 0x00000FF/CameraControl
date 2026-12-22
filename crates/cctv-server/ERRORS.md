# Error codes

Generated from the table in `src/error.rs`; `UPDATE_ERRORS=1 cargo test -p cctv-server errors_md` rewrites it.

Every `error`, `error.fields.*` and `reason` is `{code, params, message}`. A code without a status appears only in `error.fields` or inside a successful response; those with one may appear there as well. `detail` is text from the camera, encoder or an outside service, in English and not translatable.

| Code | Status | Params | English message |
|---|---|---|---|
| `invalid_request` | 400 | `detail` | The request is malformed: {detail} |
| `invalid_text` | 400 | `field`, `min`, `max` | {field} must have {min} to {max} characters and no control characters. |
| `invalid_range` | 400 | `max_seconds` | `from` must be before `to`, at most {max_seconds} seconds apart. |
| `consent_required` | 400 |  | The person's consent must be confirmed. |
| `unauthorized` | 401 |  | Sign in first. |
| `bad_origin` | 403 |  | The request comes from an address that is not allowed; see server.public_url and allowed_origins. |
| `not_found` | 404 |  | Not found. |
| `method_not_allowed` | 405 |  | This method is not supported here. |
| `too_large` | 413 | `max_bytes` | The request is larger than {max_bytes} bytes. |
| `too_many_attempts` | 429 | `seconds` | Too many attempts. Try again in {seconds} seconds. |
| `internal` | 500 |  | Internal error; see the server log. |
| `timeout` | 503 |  | The server did not answer in time. |
| `busy` | 503 |  | The server is busy. Try again. |
| `database_unavailable` | 503 |  | The database cannot be reached. Recording goes on. |
| `storage_unavailable` | 503 |  | The storage directory is not available. Is its disk mounted? |
| `invalid_credentials` | 401 |  | Wrong user name or password. |
| `wrong_password` | 403 |  | Wrong password. |
| `invalid_code` | 401 |  | The code is wrong or already used. |
| `wrong_code` | 403 |  | The code is wrong or already used. |
| `code_required` | 403 |  | A code of the second factor is needed as well. |
| `pending_expired` | 401 |  | Signing in took too long. Start again with the password. |
| `reauth_required` | 403 |  | Confirm your identity again first. |
| `invalid_setup_token` | 403 |  | Wrong setup token; it is in the server log. |
| `already_set_up` | 409 |  | An administrator already exists. |
| `weak_password` | 400 | `min` | The password needs at least {min} characters. |
| `password_too_long` | 400 | `max` | The password may have at most {max} characters. |
| `totp_already_enabled` | 409 |  | The second factor is already on. |
| `totp_not_enabled` | 409 |  | The second factor is off. |
| `totp_not_begun` | 409 |  | Start setting up the second factor again. |
| `passkey_failed` | 403 |  | The passkey could not be verified. |
| `unknown_passkey` | 403 |  | This passkey is not registered here. |
| `challenge_expired` | 400 |  | The request has expired. Try again. |
| `no_passkeys` | 409 |  | No passkey is registered. |
| `passkey_exists` | 409 |  | This passkey is already registered. |
| `passkeys_no_url` | 409 |  | Passkeys need server.public_url to be set. |
| `passkeys_bad_url` | 409 |  | server.public_url cannot be used for passkeys. |
| `passkeys_ip_address` | 409 |  | Passkeys need a host name; server.public_url is an IP address. |
| `passkeys_no_https` | 409 |  | Passkeys need HTTPS. |
| `label_exists` | 409 |  | A label of this name already exists. |
| `invalid_color` | 400 |  | Unknown label colour. |
| `unknown_label` | 409 |  | No such label. |
| `unknown_person` | 409 |  | No such person, or their data has expired. |
| `already_registered` | 409 |  | This person is already registered. |
| `not_registered` | 409 |  | Only possible for registered people. |
| `expired` | 409 |  | This visitor's face has been erased; they can no longer be registered. |
| `same_person` | 409 |  | A person cannot be merged into themselves. |
| `merge_into_unregistered` | 409 |  | A registered person cannot be merged into an unregistered one. |
| `invalid_image` | 400 |  | Not a readable JPEG, PNG or WebP picture, or too large. |
| `no_face` | 422 |  | No usable face. |
| `multiple_faces` | 422 | `count` | The picture shows {count} faces; one is needed. |
| `low_quality` | 422 | `quality`, `min` | The face is too blurred, dark, small or turned away ({quality}, at least {min} needed). |
| `vision_unavailable` | 503 |  | Face recognition is not available; its models are not loaded. |
| `no_video` | 503 |  | The camera delivers no picture at the moment. |
| `not_hashed_yet` | 409 |  | The recording's hash is still being computed. |
| `timestamping_off` | 409 |  | No timestamp service is enabled. |
| `version_conflict` | 409 |  | The settings were changed elsewhere meanwhile. |
| `invalid_settings` | 422 |  | Some settings are not valid; see `fields`. |
| `camera_failed` | 422 | `detail` | The camera delivered no video with these settings; the old ones are back. {detail} |
| `control_failed` | 422 | `detail` | The camera refused the setting: {detail} |
| `camera_unavailable` | 409 | `detail` | The camera cannot be reached: {detail} |
| `unknown_camera` | 409 |  | No such camera. |
| `outside_roots` | 403 |  | Outside the directories allowed for footage (storage_roots). |
| `system_directory` | 403 |  | A system directory cannot hold footage. |
| `directory_not_found` | 404 |  | No such directory. |
| `not_a_directory` | 409 |  | Not a directory. |
| `not_writable` | 409 |  | The server may not write there. |
| `directory_exists` | 409 |  | The directory already exists. |
| `invalid_directory_name` | 400 |  | Not a usable directory name. |
| `inside_storage` | 409 |  | This directory belongs to another storage directory. |
| `copied_storage` | 409 |  | This is a copy of a storage directory already in use. |
| `required` | - |  | A value is needed. |
| `invalid_value` | - | `detail` | Not a possible value: {detail} |
| `out_of_range` | - | `min`, `max` | Must be between {min} and {max}. |
| `unsupported_size` | - | `sizes` | The camera does not offer this size. It offers: {sizes}. |
| `unsupported_fps` | - | `fps` | The camera does not offer this rate at this size. It offers: {fps}. |
| `unknown_control` | - | `name` | The camera has no control named {name}. |
| `disk_too_small` | - | `total_gb` | The disk has only {total_gb} GB. |
| `unknown_device` | - |  | No such render device. |
| `encoder_unavailable` | - | `detail` | This encoder does not work here: {detail} |
| `duplicate_id` | - | `id` | The id {id} is used twice. |
| `invalid_url` | - |  | Must be an http or https address without credentials. |
| `invalid_certificate` | - |  | Not a PEM certificate. |
| `invalid_config` | - | `detail` | The configuration file is not usable: {detail} |
| `database_unusable` | - | `detail` | The database cannot be used: {detail} |
| `storage_missing` | - | `path` | The storage directory {path} is not available; nothing is recorded. |
| `storage_failed` | - | `path`, `detail` | The storage directory {path} cannot be used; nothing is recorded: {detail} |
| `capture_failed` | - | `detail` | Capture does not start: {detail} |
| `stamp_unreachable` | - | `detail` | The timestamp service could not be reached or refused: {detail} |
| `stamp_invalid` | - | `detail` | The proof does not hold: {detail} |
| `stamp_pending` | - |  | The proof is not in a Bitcoin block yet. |
| `stamp_missing` | - |  | The service has not delivered a proof yet. |
