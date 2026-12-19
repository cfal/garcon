import type { PullRequestEventField, PullRequestTriggerConfig } from '$shared/pull-request-trigger';
import type { WorkflowSchema, WorkflowTarget } from '$shared/workflow-types';
import {
	compatiblePullRequestInputs,
	suggestedPullRequestInputs,
} from '$lib/workflows/triggers/workflow-pr-inputs.js';
import { triggerInputRawValue } from './workflow-pull-request-trigger-review.js';

export class WorkflowPullRequestTriggerProposal {
	agentId = $state('');
	maxLaunches = $state<number | undefined>(1);
	maxFirings = $state<number | undefined>(10);
	dailyLimit = $state<number | undefined>(2);
	debounceMinutes = $state<number | undefined>(5);
	skipDrafts = $state(true);
	trustedAuthorsOnly = $state(true);
	onlyWhenReviewRequested = $state(false);
	postToGithub = $state(false);
	confirmPosting = $state(false);
	fixed = $state<Record<string, string>>({});
	mapping = $state<Partial<Record<string, PullRequestEventField>>>({});

	constructor(initialSchema: WorkflowSchema) {
		this.mapping = suggestedPullRequestInputs(initialSchema);
	}

	reset(schema: WorkflowSchema): void {
		this.agentId = '';
		this.maxLaunches = 1;
		this.maxFirings = 10;
		this.dailyLimit = 2;
		this.debounceMinutes = 5;
		this.skipDrafts = true;
		this.trustedAuthorsOnly = true;
		this.onlyWhenReviewRequested = false;
		this.postToGithub = false;
		this.confirmPosting = false;
		this.fixed = {};
		this.mapping = suggestedPullRequestInputs(schema);
	}

	applyPrior(prior: PullRequestTriggerConfig, nextSchema: WorkflowSchema): void {
		this.agentId = prior.target.agentId;
		this.maxLaunches = prior.budget.maxLaunches;
		this.maxFirings = prior.maxFirings;
		this.dailyLimit = prior.dailyLimit;
		this.debounceMinutes = prior.debounceMinutes;
		this.skipDrafts = prior.filters.skipDrafts;
		this.trustedAuthorsOnly = prior.filters.trustedAuthorsOnly;
		this.onlyWhenReviewRequested = prior.filters.onlyWhenReviewRequested;
		this.postToGithub = prior.postToGithub === true;
		this.confirmPosting = false;
		const nextMapping: Partial<Record<string, PullRequestEventField>> = {};
		const nextFixed: Record<string, string> = {};
		const suggested = suggestedPullRequestInputs(nextSchema);
		const priorFields = new Set([
			...Object.keys(prior.fixedInputs),
			...Object.keys(prior.eventInputs),
		]);
		for (const [field, type] of Object.entries(nextSchema)) {
			const priorEvent = prior.eventInputs[field];
			if (priorEvent && compatiblePullRequestInputs(type).includes(priorEvent)) {
				nextMapping[field] = priorEvent;
			} else if (Object.hasOwn(prior.fixedInputs, field)) {
				nextFixed[field] = triggerInputRawValue(type, prior.fixedInputs[field]);
			} else if (Object.hasOwn(prior.eventInputs, field)) {
				nextFixed[field] = '';
			} else if (!priorFields.has(field) && suggested[field]) {
				nextMapping[field] = suggested[field];
			} else {
				nextFixed[field] = '';
			}
		}
		this.mapping = nextMapping;
		this.fixed = nextFixed;
	}

	selectTarget(value: WorkflowTarget): void {
		this.agentId = value.agentId;
	}
}
