-- Recording also goes on for somebody in view who does not move enough to
-- count as motion. The timeline keeps both, told apart.
ALTER TABLE motion ADD COLUMN reason text NOT NULL DEFAULT 'motion'
  CHECK (reason IN ('motion', 'person'));
