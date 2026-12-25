import { choicePreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

export const IMAGE_CACHE_SIZE_MIB_VALUES = [8, 16, 32, 64, 128, 256, 512] as const;
type ImageCacheSizeMiB = (typeof IMAGE_CACHE_SIZE_MIB_VALUES)[number];

export function isImageCacheSizeMiB(value: unknown): value is ImageCacheSizeMiB {
	return (
		typeof value === 'number' && IMAGE_CACHE_SIZE_MIB_VALUES.includes(value as ImageCacheSizeMiB)
	);
}

export const IMAGE_PREFERENCE_DEFINITIONS = [
	choicePreference('imageCacheSizeMiB', isImageCacheSizeMiB, 64),
] as const satisfies readonly PreferenceDefinition[];
