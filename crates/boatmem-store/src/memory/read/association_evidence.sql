retracted AS NOT MATERIALIZED (
    SELECT payload_json AS p FROM events WHERE kind='retraction' AND tx_seq<=:k
      AND effective_utc_us<=:d AND epistemic_level<>'hearsay'
),
erased_digest(sha) AS (
    SELECT target_key FROM forget_rules WHERE mode='hard_forget' AND target_kind='fingerprint'
    UNION SELECT fingerprint_sha256 FROM forget_rules WHERE mode='hard_forget' AND fingerprint_sha256 IS NOT NULL
    UNION SELECT sha256 FROM erasable_payloads WHERE erased_seq IS NOT NULL
),
live_revision AS NOT MATERIALIZED (
    SELECT r.* FROM source_revisions r JOIN sources s USING(source_id)
    WHERE r.created_seq<=:k AND (:scope IS NULL OR s.namespace=:scope)
      AND NOT EXISTS (SELECT 1 FROM projection_outbox p WHERE p.event_kind='forget' AND p.object_id=r.revision_id AND json_type(p.payload_json,'$.revision_id')='text')
      AND r.blob_sha256 NOT IN erased_digest
      AND NOT EXISTS (SELECT 1 FROM retracted WHERE json_extract(p,'$.target.revision_id')=r.revision_id)
),
-- A single withdrawn evidence link or generation hides its intersecting spans.
-- Future anchors only enter this set through an irrevocably erased fingerprint.
blocked_anchor(id) AS (
    SELECT a.anchor_id FROM anchors a WHERE a.quote_sha256 IN erased_digest
    UNION SELECT json_extract(p,'$.target.anchor_id') FROM retracted WHERE json_type(p,'$.target.anchor_id')='text'
    UNION SELECT x.anchor_id FROM event_evidence x JOIN events e USING(event_id)
      WHERE x.tx_seq<=:k AND EXISTS (SELECT 1 FROM retracted WHERE json_extract(p,'$.target.decision_key')=e.decision_key AND json_extract(p,'$.target.generation')=e.generation)
    UNION SELECT x.anchor_id FROM event_evidence x JOIN events e USING(event_id)
      WHERE x.tx_seq<=:k GROUP BY x.anchor_id HAVING min(e.effective_utc_us)>:d
),
blocked_span AS MATERIALIZED (
    SELECT a.* FROM blocked_anchor b JOIN anchors a ON a.anchor_id=b.id
),
live_anchor AS NOT MATERIALIZED (
    SELECT a.anchor_id FROM anchors a JOIN live_revision r USING(revision_id)
    WHERE a.created_seq<=:k AND NOT EXISTS (SELECT 1 FROM blocked_span b WHERE b.revision_id=a.revision_id AND b.start_byte<a.end_byte AND a.start_byte<b.end_byte)
),
live_occurrence AS NOT MATERIALIZED (
    SELECT o.occurrence_id FROM record_occurrences o JOIN live_revision r USING(revision_id)
    WHERE o.created_seq<=:k AND (r.media_type GLOB 'text/*' OR r.media_type='application/json' OR r.media_type GLOB 'application/json;*')
      AND (json_extract(o.occurrence_json,'$.observed_utc_us') IS NULL OR CAST(json_extract(o.occurrence_json,'$.observed_utc_us') AS INTEGER)<=:d)
      AND json_extract(o.occurrence_json,'$.quote_sha256') NOT IN erased_digest
      AND NOT EXISTS (SELECT 1 FROM forget_rules f WHERE f.target_kind='occurrence' AND f.mode='hard_forget' AND f.target_key=o.occurrence_id)
      AND NOT EXISTS (SELECT 1 FROM blocked_span b WHERE b.revision_id=o.revision_id AND b.start_byte<json_extract(o.occurrence_json,'$.end_byte') AND json_extract(o.occurrence_json,'$.start_byte')<b.end_byte)
)
