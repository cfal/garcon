import { createContext } from 'svelte';
import type { TicketChatController } from '$lib/tickets/chat/ticket-chat-controller.svelte.js';

export const [getTicketChat, setTicketChat] = createContext<TicketChatController>();
