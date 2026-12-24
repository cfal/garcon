export const UNLIMITED_LAUNCHES = 0xffffffff;

export function validLaunchLimit(value: unknown): value is number | undefined {
	return value === undefined || (typeof value === 'number' && Number.isInteger(value) && value > 0 && value < UNLIMITED_LAUNCHES);
}
