ALTER TABLE users ADD COLUMN is_admin BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE compositions ADD COLUMN featured_weight INTEGER NOT NULL DEFAULT 0;

DROP INDEX IF EXISTS idx_compositions_is_featured;
CREATE INDEX idx_compositions_featured_order ON compositions(is_featured, featured_weight DESC, id DESC);

-- Curation changes shouldn't count as the author modifying their composition.
DROP TRIGGER IF EXISTS update_composition_updated_at;
CREATE TRIGGER update_composition_updated_at
AFTER UPDATE ON compositions
FOR EACH ROW
WHEN NEW.is_featured IS OLD.is_featured AND NEW.featured_weight IS OLD.featured_weight
BEGIN
  UPDATE compositions SET updated_at = CURRENT_TIMESTAMP WHERE id = NEW.id;
END;
