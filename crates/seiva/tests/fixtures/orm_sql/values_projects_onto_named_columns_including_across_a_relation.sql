SELECT "applications"."name", "j_tenant"."slug" FROM "applications" LEFT JOIN "tenants" AS "j_tenant" ON "applications"."tenant" = "j_tenant"."id" ORDER BY "applications"."created_at" DESC

-- no parameters
-- result columns:
--   name : Text
--   tenant__slug : Text
