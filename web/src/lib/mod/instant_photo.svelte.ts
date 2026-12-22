// The photo of a reported Instant, for the moderator's console. The moderators' route answers it in
// base 64 and no-store, with no address of its own, so the bytes live in this page only: an object
// URL made when the moderator taps Show, revoked when they hide it, leave the report or the page
// goes into the back and forward cache, and the base 64 text is dropped with it.
export type InstantPhoto = { content_type: string; data: string };

export type Urls = {
	make: (bytes: Uint8Array, type: string) => string;
	revoke: (url: string) => void;
};

const browserUrls: Urls = {
	make: (bytes, type) => URL.createObjectURL(new Blob([bytes as BlobPart], { type })),
	revoke: (url) => URL.revokeObjectURL(url)
};

export class PhotoHold {
	url = $state('');
	private photo: InstantPhoto | null;

	constructor(
		photo: InstantPhoto | null,
		private readonly urls: Urls = browserUrls
	) {
		this.photo = photo;
	}

	// Whether there is a photo to show: a held Instant whose file is gone has none.
	get has(): boolean {
		return this.photo !== null;
	}

	show(): void {
		if (!this.photo || this.url) return;
		const bin = atob(this.photo.data);
		const bytes = new Uint8Array(bin.length);
		for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
		this.url = this.urls.make(bytes, this.photo.content_type);
	}

	hide(): void {
		if (this.url) this.urls.revoke(this.url);
		this.url = '';
	}

	// The moderator leaves: the picture and the bytes behind it go.
	drop(): void {
		this.hide();
		this.photo = null;
	}
}
