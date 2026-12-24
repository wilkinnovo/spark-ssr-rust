UPDATE scanner_clock SET tick = tick + 1 WHERE id = 1;
UPDATE scanner_candidates
SET score = 45 + ((SELECT tick FROM scanner_clock) * 11 + id * 31) % 54,
    move = ((SELECT tick FROM scanner_clock) * 3 + id * 13) % 41 - 20
WHERE id % 4 = (SELECT tick FROM scanner_clock) % 4;
INSERT INTO scanner_alerts (tick, headline)
SELECT tick, printf('Simulated scanner alert #%d', tick)
FROM scanner_clock WHERE tick % 4 = 0;
DELETE FROM scanner_alerts WHERE tick < (SELECT tick FROM scanner_clock) - 320;
INSERT INTO scanner_samples (tick, score)
SELECT tick, (SELECT score FROM scanner_candidates WHERE id = 1) FROM scanner_clock;
DELETE FROM scanner_samples WHERE tick < (SELECT tick FROM scanner_clock) - 119;
