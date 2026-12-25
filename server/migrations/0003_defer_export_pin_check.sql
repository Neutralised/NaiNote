-- Account deletion cascades to assets before the longer path through replicas
-- and exports removes their pins. A surviving pin still blocks commit.
ALTER TABLE export_asset_pins
    ALTER CONSTRAINT export_asset_pins_user_id_hash_fkey DEFERRABLE INITIALLY DEFERRED;
