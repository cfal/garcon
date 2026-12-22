import * as m from '$lib/paraglide/messages.js';
import type { ScriptPermissionValue } from '$shared/script-permissions';
import type { ChatScriptPickerChoice } from './chat-script-picker';

export function chatScriptChoiceLabel(choice: ChatScriptPickerChoice): string {
	switch (choice) {
		case 'executor':
			return m.chat_script_picker_inherit();
		case 'off':
			return m.executor_policy_off();
		case 'read-only':
			return m.executor_policy_read();
		case 'standard':
			return m.executor_policy_standard();
		case 'privileged':
			return m.executor_policy_privileged();
		case 'custom':
			return m.executor_policy_custom();
	}
}

export function chatScriptChoiceDescription(choice: ChatScriptPickerChoice): string {
	switch (choice) {
		case 'executor':
			return m.chat_script_picker_inherit_description();
		case 'off':
			return m.chat_script_picker_off_description();
		case 'read-only':
			return m.chat_script_picker_read_only_description();
		case 'standard':
			return m.chat_script_picker_standard_description();
		case 'privileged':
			return m.chat_script_picker_privileged_description();
		case 'custom':
			return m.chat_script_picker_custom_description();
	}
}

export function chatScriptValueLabel(value: ScriptPermissionValue): string {
	switch (value) {
		case 'allow':
			return m.executor_policy_allow();
		case 'ask':
			return m.executor_policy_ask();
		case 'deny':
			return m.executor_policy_deny();
	}
}
