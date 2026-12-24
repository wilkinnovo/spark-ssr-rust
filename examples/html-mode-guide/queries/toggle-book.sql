UPDATE books
SET finished = 1 - finished
WHERE id = :body.id;
