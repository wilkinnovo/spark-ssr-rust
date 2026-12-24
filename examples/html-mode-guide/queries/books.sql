SELECT id, title, author, finished
FROM books
WHERE instr(lower(title || ' ' || author), lower(coalesce(:query.q, ''))) > 0
ORDER BY id DESC
LIMIT 100;
