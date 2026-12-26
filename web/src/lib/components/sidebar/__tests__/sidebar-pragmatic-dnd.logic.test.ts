import { describe, expect, it } from 'vitest';
import { getSidebarChatDragData, isSidebarChatDragData } from '../sidebar-pragmatic-dnd';
describe('sidebar pragmatic drag data', () => {
	it('accepts generated sidebar chat drag data', () => {
		const data = getSidebarChatDragData({
			chatId: 'chat-1',
			list: 'normal',
			instanceId: Symbol('instance'),
		});

		expect(isSidebarChatDragData(data)).toBe(true);
	});

	it('accepts public string-keyed sidebar chat drag data records', () => {
		const instanceId = Symbol('instance');

		expect(
			isSidebarChatDragData({
				kind: 'sidebar-chat',
				chatId: 'chat-1',
				list: 'normal',
				instanceId,
			}),
		).toBe(true);
	});

	it.each([
		{ name: 'null', value: null },
		{ name: 'kind-only records', value: { kind: 'sidebar-chat' } },
		{
			name: 'records without chatId',
			value: { kind: 'sidebar-chat', list: 'normal', instanceId: Symbol('instance') },
		},
		{
			name: 'records with an invalid list',
			value: {
				kind: 'sidebar-chat',
				chatId: 'chat-1',
				list: 'other',
				instanceId: Symbol('instance'),
			},
		},
		{
			name: 'records without instanceId',
			value: { kind: 'sidebar-chat', chatId: 'chat-1', list: 'normal' },
		},
	])('rejects $name', ({ value }) => {
		expect(isSidebarChatDragData(value)).toBe(false);
	});
});
