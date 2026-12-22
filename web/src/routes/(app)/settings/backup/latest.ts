// Runs reads one after the other in start order and drops the answer of one that finished after a
// newer one began, so an older read never lands last.
export function latestOnly(): <T>(work: () => Promise<T>) => Promise<{ value: T } | null> {
	let newest = 0;
	return async (work) => {
		const mine = ++newest;
		const value = await work();
		return mine === newest ? { value } : null;
	};
}
