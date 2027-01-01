import { matchSnippetTemplateTokens } from '../../../../contract/snippets.ts';

const templates = [
  '', '{{arguments}}', '{{chat_id}} {{current_date}} {{current_date_local}}',
  '\ud83d\ude00 \ud83d\ude00 {{project_path}}', '\\{{arguments}} \\\\{{project_path}} \\\\\\{{chat_id}}',
  '{{ current_date }} {{current_time}} {{{{arguments}}}}',
];

console.log(JSON.stringify({
  tokens: templates.map(template => [template, [...matchSnippetTemplateTokens(template)]]),
}));
