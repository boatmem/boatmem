SELECT m.subject_key,'memory_item',m.item_id,'shared_entity',NULL,NULL FROM live_memory m WHERE {memory_filter}
    UNION ALL SELECT e.from_id,'memory_item',e.to_id,e.edge_kind,e.rationale,e.edge_id FROM live_edge e JOIN live_memory m ON m.item_id=e.to_id WHERE {edge_filter} AND e.edge_kind NOT GLOB 'evolves_*'
    UNION ALL SELECT oe.entity_id,'occurrence',oe.occurrence_id,'shared_entity',NULL,oe.binding_id FROM occurrence_entities oe
      JOIN live_occurrence o USING(occurrence_id)
      WHERE {binding_filter} AND oe.created_seq<=:k AND CAST(json_extract(oe.payload,'$.effective_from_utc_us') AS INTEGER)<=:d
      AND NOT EXISTS (SELECT 1 FROM entity_retractions er WHERE json_extract(er.payload,'$.target_kind.binding.binding_id')=oe.binding_id
          AND er.created_seq<=:k AND CAST(json_extract(er.payload,'$.effective_utc_us') AS INTEGER)<=:d)
      AND EXISTS (SELECT 1 FROM live_anchor a WHERE a.anchor_id=json_extract(oe.payload,'$.span_anchor_id'))
      AND NOT EXISTS (SELECT 1 FROM json_each(oe.payload,'$.basis_anchor_ids') j WHERE NOT EXISTS (SELECT 1 FROM live_anchor a WHERE a.anchor_id=j.value))
