import { describe, expect, it } from 'vitest';
import { BACKUP_TEXT as T } from './words.ts';

// What this device keeps is a key made from the recovery key, not the recovery key (lib/chat/backup.ts).
describe('the recovery key hint on the backup page', () => {
	it('says the device keeps a key made from it', () => {
		expect(T.keyHint).toContain('This device keeps a key made from it to make each backup.');
		expect(T.keyHint).not.toContain('keeps it to make');
	});
});
