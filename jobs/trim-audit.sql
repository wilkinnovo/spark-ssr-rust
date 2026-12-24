DELETE FROM audit WHERE datetime(created_at) < datetime('now', '-30 days');
