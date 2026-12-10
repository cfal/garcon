declare global {
	var __GARCON_APP_TITLE__: import('$lib/stores/app-title').PublicAppTitle | undefined;

	namespace App {
	}
}

export {};
