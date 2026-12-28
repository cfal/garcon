import { apiDelete, apiPost, apiPut } from './client.js';
import {
	parsePreambleDataResponse,
	type ClearPreambleDataRequest,
	type DeletePreambleDataRequest,
	type PreambleDataResponse,
	type SetPreambleDataRequest,
} from '$shared/preamble-data';

const ROUTE = '/api/v1/preambles/data';

export async function readPreambleData(id: string): Promise<PreambleDataResponse> {
	return parsePreambleDataResponse(await apiPost(ROUTE, { id }));
}

export async function setPreambleData(
	request: SetPreambleDataRequest,
): Promise<PreambleDataResponse> {
	return parsePreambleDataResponse(await apiPut(ROUTE, request));
}

export async function deletePreambleData(
	request: DeletePreambleDataRequest,
): Promise<PreambleDataResponse> {
	return parsePreambleDataResponse(await apiDelete(ROUTE, request));
}

export async function clearPreambleData(
	request: ClearPreambleDataRequest,
): Promise<PreambleDataResponse> {
	return parsePreambleDataResponse(await apiPost(`${ROUTE}/clear`, request));
}
