-- Digest of each finished recording. Outlives the recording, so that copies
-- handed out can still be checked; the two meet through location and path,
-- which are never used twice.
CREATE TABLE evidence (
  id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  location_id bigint NOT NULL REFERENCES locations,
  path text NOT NULL,
  sha256 bytea NOT NULL,
  started_at timestamptz NOT NULL,
  ended_at timestamptz NOT NULL,
  bytes bigint NOT NULL,
  had_motion boolean NOT NULL,
  -- What the last reading of the file gave; `unchecked` asks for another.
  state text NOT NULL CHECK (state IN ('ok', 'mismatch', 'missing', 'unchecked')),
  checked_at timestamptz NOT NULL,
  UNIQUE (location_id, path)
);
CREATE INDEX evidence_sha256 ON evidence (sha256);
CREATE INDEX evidence_state ON evidence (state) WHERE state <> 'ok';

-- Queue and result of external timestamps, one row per service.
CREATE TABLE stamps (
  evidence_id bigint NOT NULL REFERENCES evidence ON DELETE CASCADE,
  service_id text NOT NULL,
  -- As it was when asked, since a proof is checked against its root.
  service jsonb NOT NULL,
  status text NOT NULL CHECK (status IN ('queued', 'pending', 'confirmed', 'failed')),
  proof jsonb,
  attested_at timestamptz,
  bitcoin_block bigint,
  error jsonb,
  tries integer NOT NULL DEFAULT 0,
  queued_at timestamptz NOT NULL,
  -- When to ask next; null when done or given up.
  next_at timestamptz,
  PRIMARY KEY (evidence_id, service_id)
);
CREATE INDEX stamps_due ON stamps (next_at) WHERE next_at IS NOT NULL;

-- Since when timestamping has been on; null while off.
ALTER TABLE settings ADD COLUMN stamping_since timestamptz;
