-- Further tracks of a passage, when vision lost somebody for a moment and
-- found out afterwards that it was one person. Their boxes show the passage's
-- identity like those of its own track.
CREATE TABLE passage_tracks (
  run bigint NOT NULL,
  track_no bigint NOT NULL,
  passage_id bigint NOT NULL REFERENCES passages ON DELETE CASCADE,
  PRIMARY KEY (run, track_no)
);
CREATE INDEX passage_tracks_passage ON passage_tracks (passage_id);
