INSERT INTO books (title, author)
VALUES (trim(:body.title), trim(:body.author));
