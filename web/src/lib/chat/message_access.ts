import { api } from '#lib/api/client.ts';
import type { OwnDevice } from '#lib/api/types.ts';

// Whether a profile offers its Message button. Chat has to be served (GET /meta) and the viewer
// has to hold a device that is not revoked, else the button would lead to a screen that only
// explains why nothing can start. Unknown answers keep the button away until they are in. A
// browser that is not one of the viewer's devices still gets the button: the chat screens then say
// so and link to the device settings.
export function offerMessage(served: boolean | null, devices: number | null): boolean {
	return served === true && devices !== null && devices > 0;
}

// How many devices of the viewer the server holds that are not revoked, or null when it cannot
// say. It reads the list alone: the chat code and its wasm module stay unloaded on a profile.
export async function liveDevices(): Promise<number | null> {
	try {
		const list = await api<OwnDevice[]>('GET', '/me/devices');
		return Array.isArray(list) ? list.filter((d) => d.state !== 'revoked').length : null;
	} catch {
		return null;
	}
}
