import {
	getWorkflowBundle,
	getWorkflowDefinition,
	listWorkflowDefinitions,
	validateWorkflow,
} from '$lib/api/workflows.js';
import type { WorkflowDefinitionApi } from './workflow-definition-browser.svelte.js';

export const workflowDefinitionApi: WorkflowDefinitionApi = {
	list: listWorkflowDefinitions,
	detail: getWorkflowDefinition,
	bundle: getWorkflowBundle,
	validate: validateWorkflow,
};
