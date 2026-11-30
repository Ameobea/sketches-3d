-- Snapshot of the composition tabs a material's procedural texture handles depend on, so a
-- library material carries the Geoscript that generates its textures.  NULL = none.
ALTER TABLE materials ADD COLUMN texture_tabs JSON CHECK (texture_tabs IS NULL OR LENGTH(texture_tabs) <= 500000);
