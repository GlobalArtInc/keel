CREATE INDEX webhook_delivery_head ON webhook_delivery (subscription_id, next_at, id) WHERE state IN ('pending', 'failed');
