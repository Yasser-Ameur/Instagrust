// The words of the backup screen say nothing that is false in a state the screen can be in.
import { describe, expect, it } from 'vitest';
import { BACKUP_TEXT } from '../../routes/(app)/settings/backup/words.ts';

describe('the backup screen lead', () => {
	it('does not say backups are off, because the screen is shown when they are on too', () => {
		expect(BACKUP_TEXT.lead).not.toMatch(/are off/);
	});
});
