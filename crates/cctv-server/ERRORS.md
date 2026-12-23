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
| `old_face_model` | 409 |  | This face was recorded with an earlier recognition model and cannot be learned from. |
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
| `invalid_private_key` | - |  | Not an unencrypted PEM private key, or not the key of this certificate. |
| `https_required` | - |  | A client certificate needs an https address. |
| `invalid_config` | - | `detail` | The configuration file is not usable: {detail} |
| `database_newer` | 409 |  | The database was written by a newer version of this program. |
| `database_foreign` | 409 |  | The database belongs to another program. |
| `database_not_empty` | 409 |  | The database is not empty. |
| `database_empty` | 409 |  | The database is empty; there is nothing to take over. |
| `backup_not_found` | 404 |  | No such backup. |
| `backup_damaged` | 409 |  | The backup is incomplete or was changed. |
| `backup_failed` | 500 | `detail` | The database could not be backed up: {detail} |
| `restore_failed` | - | `detail` | The backup could not be restored: {detail} |
| `directory_unreadable` | - | `detail` | The directory cannot be read: {detail} |
| `storage_mismatch` | 409 |  | This directory is not one of those the database belongs to. |
| `recovery_key_invalid` | 400 |  | This is not a recovery key; a character is missing or mistyped. |
| `recovery_key_wrong` | 409 |  | The recovery key belongs to another system. |
| `recovery_key_required` | 409 |  | The database holds encrypted data; the recovery key is needed. |
| `unknown_user` | 404 |  | No such user. |
| `database_unusable` | - | `detail` | The database cannot be used: {detail} |
| `storage_missing` | - | `path` | The storage directory {path} is not available; nothing is recorded. |
| `storage_failed` | - | `path`, `detail` | The storage directory {path} cannot be used; nothing is recorded: {detail} |
| `storage_full` | - | `path`, `free_bytes`, `resume_at_bytes` | The disk holding {path} is full: {free_bytes} bytes are free. Nothing is recorded until there are {resume_at_bytes}. |
| `capture_failed` | - | `detail` | Capture does not start: {detail} |
| `stamp_missing` | - |  | The service has not delivered a proof yet. |

## Timestamp services

From cctv-attest, in `timestamps[].error`, `timestamps[].reason` and the test of a service.

| Code | Params | English message |
|---|---|---|
| `stamp_invalid_url` | `detail` | the service URL is not valid: {detail} |
| `stamp_unsupported_scheme` | `scheme` | only http and https URLs are supported, not {scheme} |
| `stamp_credentials_in_url` |  | the service URL must not contain a user name or password |
| `stamp_invalid_ca_pem` | `detail` | the CA certificate is not usable: {detail} |
| `stamp_invalid_client_cert` | `detail` | the client certificate is not usable: {detail} |
| `stamp_invalid_client_key` | `detail` | the key of the client certificate is not usable: {detail} |
| `stamp_https_required` |  | a client certificate needs an https URL |
| `stamp_wrong_service_kind` |  | the operation does not apply to this kind of service |
| `stamp_address_refused` | `host` | {host} is a loopback, link-local, metadata or otherwise refused address |
| `stamp_dns_failed` | `host` | could not resolve {host} |
| `stamp_timeout` | `host` | no answer from {host} in time |
| `stamp_connection_failed` | `host`, `detail` | could not connect to {host}: {detail} |
| `stamp_http_status` | `host`, `status` | {host} answered with HTTP status {status} |
| `stamp_redirect_refused` | `host`, `status` | {host} redirects elsewhere (HTTP {status}); redirects are not followed |
| `stamp_rate_limited` | `host`, `retry_after_s` | {host} asks for fewer requests |
| `stamp_response_too_large` | `host`, `limit_bytes` | the answer from {host} is larger than {limit_bytes} bytes |
| `stamp_internal` | `detail` | internal error: {detail} |
| `stamp_malformed` | `detail` | the proof is malformed: {detail} |
| `stamp_digest_mismatch` |  | the proof is for a different digest |
| `stamp_rejected` | `status`, `failure`, `text` | the timestamp authority refused the request: {status} {failure} {text} |
| `stamp_nonce_mismatch` |  | the token does not contain the nonce of the request |
| `stamp_unsupported_algorithm` | `oid` | algorithm {oid} is not supported |
| `stamp_signer_certificate_missing` |  | the token does not contain the certificate of its signer |
| `stamp_signature_invalid` |  | the signature of the timestamp token is wrong |
| `stamp_content_digest_mismatch` |  | the signed message digest does not match the token content |
| `stamp_certificate_id_mismatch` |  | the certificates named in the signature are not the ones of the signer |
| `stamp_not_timestamping_certificate` |  | the signer's certificate is not reserved for time stamping |
| `stamp_untrusted_chain` | `issuer` | no trusted root for the certificate issued by "{issuer}" |
| `stamp_certificate_not_valid_at_time` | `time` | a certificate was not valid at the time of the stamp ({time}) |
| `stamp_chain_invalid` | `detail` | the certificate chain is not acceptable: {detail} |
| `stamp_pending_attestation` | `calendar` | waiting for {calendar} to commit to the Bitcoin block chain |
| `stamp_no_bitcoin_attestation` |  | the proof contains no Bitcoin attestation |
| `stamp_unsupported_operation` | `op` | the proof uses operation {op}, which is not supported |
| `stamp_unknown_calendar` | `calendar` | the proof names an unknown calendar: {calendar} |
| `stamp_bitcoin_unchecked` | `height` | the proof points to Bitcoin block {height}, which has not been checked yet |
| `stamp_explorers_disagree` | `height` | block explorers disagree about Bitcoin block {height} |
| `stamp_block_header_invalid` | `height` | the header given for Bitcoin block {height} is not genuine |
| `stamp_merkle_root_mismatch` | `height` | the proof does not lead to the merkle root of Bitcoin block {height} |

# Audit actions

`action` in `GET /api/audit`, and what `detail` holds: a JSON object as text unless said otherwise.

| Action | Detail |
|---|---|
| `setup` | First administrator created. Text: how. |
| `login` | Text: `password`, `password, totp`, `password, recovery code` or `passkey`. |
| `login_failed` | Text: `password`, `totp`, `recovery code` or `passkey: <error code>`. |
| `logout` | Empty. |
| `password_change` | Text: how many other sessions ended. |
| `auth_reset` | Password and second factors reset on the host. Text. |
| `reauth` | Text: how. |
| `reauth_failed` | Text: which step. |
| `totp_enable` | Text: how many other sessions ended. |
| `totp_disable` | Text: how many other sessions ended. |
| `recovery_codes_new` | Text: how many other sessions ended. |
| `passkey_add` | Text: name and number. |
| `passkey_rename` | Text: name and number. |
| `passkey_delete` | Text: number. |
| `recovery_key` | The recovery key was shown. Empty. |
| `recording_play` | `id`, `started_at`. |
| `recording_export` | `id`, `started_at`. |
| `recording_verify` | `id`, `sha256_ok`. |
| `recording_timestamp` | `id`, `queued`. |
| `proof_export` | `id`. |
| `digest_lookup` | `sha256`, `found`. |
| `integrity_check` | Started by a user. `recordings`. |
| `integrity_failure` | A recording differs from its digest. No user. `id`, `expected`, `found`. |
| `passage_export` | The filter. |
| `passage_update` | `id` and what changed. |
| `passage_delete` | `id`. |
| `person_create` | `id`. |
| `person_register` | `id`. |
| `person_update` | `id`, `name`, `note`: what changed. |
| `person_merge` | `id`, `into_id`. |
| `person_absorb` | Visitors merged automatically. `id`, `into_id`. |
| `person_delete` | `id`. |
| `person_labels` | `id`, `label_ids`. |
| `face_add` | `id`, `person_id`. |
| `face_delete` | `id`, `person_id`. |
| `face_search` | `found`. |
| `label_create` | The label. |
| `label_update` | The label. |
| `label_delete` | `id`. |
| `settings_update` | Old and new value of each field changed. |
| `camera_controls` | The values. |
| `directory_create` | Text: path. |
| `timestamp_test` | `url`, `ok`. |
| `backup` | `name`, or `error`. |
| `retention_pause` | Empty. |
| `retention_resume` | What was past its retention: `recordings`, `passages`, `bytes`, `oldest_at`. |
| `adopt` | Reinstalled with existing data. Text. |
