-- One frontier query per depth. All predicates precede degree, sampling, and LIMIT.
WITH
front(kind,id) AS (SELECT value ->> 0,value ->> 1 FROM json_each(:front)),
seen(kind,id) AS (SELECT value ->> 0,value ->> 1 FROM json_each(:seen)),
{evidence},
live_memory AS NOT MATERIALIZED (
    SELECT p.item_id,p.subject_key FROM ({project_memory}) p WHERE p.effective_status='active'
      AND (:scope IS NULL OR p.scope=:scope) AND NOT EXISTS (SELECT 1 FROM derived_invalidations i WHERE i.derived_kind='memory_item' AND i.derived_id=p.item_id)
),
live_observation AS NOT MATERIALIZED (
    SELECT o.observation_id FROM observations o WHERE {observation_visible} AND {observation_active}
      AND (:scope IS NULL OR o.scope=:scope) AND NOT EXISTS (SELECT 1 FROM derived_invalidations i WHERE i.derived_kind='observation' AND i.derived_id=o.observation_id)
),
live_edge AS NOT MATERIALIZED (
    SELECT e.* FROM memory_edges e WHERE {edge_visibility} AND (:scope IS NULL OR e.scope=:scope)
      AND (e.basis_anchor_id IS NULL OR EXISTS (SELECT 1 FROM live_anchor a WHERE a.anchor_id=e.basis_anchor_id))
),
-- Both legs of an entity bridge must independently have visible provenance.
front_members(entity,kind,id,relation,rationale,edge_id) AS ({front_members}),
origin AS MATERIALIZED (
    SELECT m.* FROM front_members m
      JOIN entities x ON x.entity_id=m.entity AND x.created_seq<=:k
),
-- An opaque entity ID can have only an anonymous display alias. A withdrawn,
-- out-of-scope or as-yet unknown alias must have no effect on traversal.
visible_alias(entity,label) AS (
    SELECT a.entity_id,lower(trim(json_extract(a.payload,'$.alias_text')))
    FROM entity_aliases a WHERE a.entity_id IN (SELECT entity FROM origin) AND a.created_seq<=:k
      AND (:scope IS NULL OR json_extract(a.payload,'$.scope')=:scope)
      AND CAST(json_extract(a.payload,'$.effective_from_utc_us') AS INTEGER)<=:d
      AND (json_extract(a.payload,'$.effective_to_utc_us') IS NULL OR CAST(json_extract(a.payload,'$.effective_to_utc_us') AS INTEGER)>:d)
      AND (json_extract(a.payload,'$.basis_anchor_id') IS NULL OR EXISTS (
          SELECT 1 FROM live_anchor b WHERE b.anchor_id=json_extract(a.payload,'$.basis_anchor_id')))
      AND NOT EXISTS (SELECT 1 FROM entity_retractions er
          WHERE json_extract(er.payload,'$.target_kind.alias.alias_id')=a.alias_id AND er.created_seq<=:k
            AND CAST(json_extract(er.payload,'$.effective_utc_us') AS INTEGER)<=:d)
),
anonymous(entity) AS (
    SELECT entity FROM visible_alias GROUP BY entity HAVING min({anonymous_alias})
    UNION SELECT entity FROM (SELECT DISTINCT entity,lower(trim(entity)) AS label FROM origin) WHERE {anonymous_alias}
),
local_members(entity,kind,id,relation,rationale,edge_id) AS ({local_members}),
member_choice AS (
    SELECT m.*,row_number() OVER (PARTITION BY m.entity,m.kind,m.id ORDER BY m.relation='shared_entity',m.relation,m.edge_id) AS choice
    FROM local_members m
),
member AS MATERIALIZED (
    SELECT m.*,count(*) OVER (PARTITION BY entity) AS degree,
      row_number() OVER (PARTITION BY entity ORDER BY EXISTS (SELECT 1 FROM seen s WHERE s.kind=m.kind AND s.id=m.id),kind,id) AS sample
    FROM member_choice m WHERE choice=1
),
side(src,dst,relation,via,weight) AS (SELECT value->>0,value->>1,value->>2,value->>3,value->>4 FROM json_each(:edges)),
side_routes(src,dst,relation,direction,via,weight) AS (
    SELECT src,dst,relation,'outgoing',via,weight FROM side UNION ALL SELECT dst,src,relation,'incoming',via,weight FROM side
),
routes(src_kind,src,dst_kind,dst,relation,direction,via,rationale,weight,clipped) AS (
    SELECT 'occurrence',s.src,'occurrence',s.dst,s.relation,s.direction,s.via,NULL,s.weight/count(*) OVER (PARTITION BY s.src),0
        FROM side_routes s JOIN front f ON f.kind='occurrence' AND s.src=f.id
    UNION ALL
    SELECT f.kind,f.id,'memory_item',e.to_id,e.edge_kind,'outgoing',e.edge_id,e.rationale,1.0,0
        FROM front f JOIN live_edge e ON e.from_id=f.id JOIN live_memory m ON m.item_id=e.to_id
        WHERE f.kind='memory_item'
    UNION ALL
    SELECT f.kind,f.id,'memory_item',e.from_id,e.edge_kind,'incoming',e.edge_id,e.rationale,1.0,0
        FROM front f JOIN live_edge e ON e.to_id=f.id JOIN live_memory m ON m.item_id=e.from_id
        WHERE f.kind='memory_item'
    UNION ALL
    SELECT f.kind,f.id,i.input_kind,i.input_id,'derivation_input','outgoing',NULL,NULL,1.0,0
        FROM front f JOIN derivation_inputs i ON i.derived_kind=f.kind AND i.derived_id=f.id WHERE i.created_seq<=:k AND {input_visible}
    UNION ALL
    SELECT f.kind,f.id,i.derived_kind,i.derived_id,'derivation_input','incoming',NULL,NULL,1.0,0
        FROM front f JOIN derivation_inputs i ON i.input_kind=f.kind AND i.input_id=f.id WHERE i.created_seq<=:k AND {derived_visible}
    UNION ALL
    SELECT o.kind,o.id,m.kind,m.id,
      CASE WHEN m.relation='shared_entity' THEN o.relation ELSE m.relation END,
      CASE WHEN m.relation<>'shared_entity' THEN 'outgoing' WHEN o.relation<>'shared_entity' THEN 'incoming' ELSE 'undirected' END,
      o.entity,coalesce(m.rationale,o.rationale),
      CASE WHEN m.relation<>'shared_entity' OR o.relation<>'shared_entity' THEN 1.0/m.degree ELSE 1.0/m.degree/m.degree END,
      m.degree>=:hub AND o.relation='shared_entity' AND m.relation='shared_entity'
    FROM origin o JOIN member m USING(entity)
    WHERE o.relation<>'shared_entity' OR m.relation<>'shared_entity' OR (
      o.entity NOT IN anonymous
      AND (m.degree<:hub OR (:depth=0 AND m.sample<=:sample))
    )
),
choice AS (
    SELECT r.*,row_number() OVER (PARTITION BY src_kind,src,dst_kind,dst ORDER BY weight DESC,relation,via,direction,rationale) AS n
    FROM routes r WHERE (src_kind,src)<>(dst_kind,dst) AND (
      (dst_kind,dst) NOT IN seen OR ((dst_kind,dst) IN front AND (src_kind,src)<(dst_kind,dst))
    )
)
SELECT src_kind,src,dst_kind,dst,relation,direction,via,rationale,weight,clipped FROM choice WHERE n=1
ORDER BY (:depth=:max_hops AND (dst_kind,dst) NOT IN seen),weight DESC,
    row_number() OVER (PARTITION BY src_kind,src ORDER BY weight DESC,dst_kind,dst),src_kind,src,dst_kind,dst LIMIT :take
