CREATE VIEW dns_zone_listing AS
SELECT z.id, 'zone'::text AS kind, z.name, z.state, z.account_id, NULL::text AS primary_id,
       z.serial, z.error, z.updated_at
FROM dns_zone z
UNION ALL
SELECT r.id, 'replica'::text, r.name, r.state, NULL::text, r.primary_id,
       r.serial, r.error, r.updated_at
FROM dns_replica r;
