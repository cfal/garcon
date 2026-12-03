import { invokeRawRouteHandler, unhandledRouteErrorResponse } from '../../../../legacy/server/controller/lib/http-route.ts';
import { withJsonBody } from '../../../../legacy/server/controller/lib/json-route.ts';

const url = 'http://localhost/api/v1/git/commit-index';
const failure = new Error('Stream aborted');
const body = new ReadableStream({ start(controller) { controller.error(failure); } });
const request = new Request(url, { method: 'POST', body, headers: { 'Content-Type': 'application/json' } });
const handler = withJsonBody(() => { throw new Error('Failed body reached the Git route'); });
const response = await invokeRawRouteHandler(handler, request, undefined, { principal: null })
  .catch(error => {
    if (error !== failure) throw error;
    return unhandledRouteErrorResponse(error);
  });
console.log(JSON.stringify({ status: response.status, body: await response.json() }));
