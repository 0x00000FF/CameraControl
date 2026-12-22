-- Which model computed an embedding. Those of different models mean nothing
-- to each other.
ALTER TABLE faces ADD COLUMN model text NOT NULL DEFAULT 'sface_2021dec';
ALTER TABLE faces ALTER COLUMN model DROP DEFAULT;
ALTER TABLE passages ADD COLUMN face_model text;
UPDATE passages SET face_model = 'sface_2021dec' WHERE face_embedding IS NOT NULL;
