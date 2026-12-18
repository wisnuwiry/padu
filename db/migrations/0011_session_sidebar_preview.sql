ALTER TABLE `sessions` ADD `last_user_preview` text;
-- statement-breakpoint
ALTER TABLE `sessions` ADD `last_assistant_preview` text;
-- statement-breakpoint
ALTER TABLE `sessions` ADD `last_seen_reply_at` integer;
-- statement-breakpoint
UPDATE `sessions` SET `last_seen_reply_at` = `last_reply_at` WHERE `last_seen_reply_at` IS NULL;
-- statement-breakpoint
UPDATE `sessions`
SET `last_user_preview` = (
  SELECT NULLIF(trim(substr(replace(replace(replace(coalesce(nullif(`display_content`, ''), `content`), char(10), ' '), char(13), ' '), char(9), ' '), 1, 240)), '')
  FROM `messages`
  WHERE `messages`.`session_id` = `sessions`.`id` AND `role` = 'user'
  ORDER BY `position` DESC
  LIMIT 1
)
WHERE `last_user_preview` IS NULL;
-- statement-breakpoint
UPDATE `sessions`
SET `last_assistant_preview` = (
  SELECT NULLIF(trim(substr(replace(replace(replace(coalesce(nullif(`display_content`, ''), `content`), char(10), ' '), char(13), ' '), char(9), ' '), 1, 240)), '')
  FROM `messages`
  WHERE `messages`.`session_id` = `sessions`.`id` AND `role` = 'assistant'
  ORDER BY `position` DESC
  LIMIT 1
)
WHERE `last_assistant_preview` IS NULL;
