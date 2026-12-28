-- Whoever may write to all may join calls (8) and speak there (16), until someone decides
-- otherwise.
UPDATE roles SET permissions = permissions | 24 WHERE is_everyone AND permissions & 2 <> 0;
