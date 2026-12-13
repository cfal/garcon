import { matchSnippetTemplateTokens, normalizeSnippetDefinitionInput } from '../../../../contract/snippets.ts';


const templates = [
  '', '{{arguments}}', '{{chat_id}} {{current_date}} {{current_date_local}}',
  '\ud83d\ude00 \ud83d\ude00 {{project_path}}', '\\{{arguments}} \\\\{{project_path}} \\\\\\{{chat_id}}',
  '{{ current_date }} {{current_time}} {{{{arguments}}}}',
];

const inherited = Object.assign(Object.create({ shortName: 'review_api' }), {
  template: 'Synthetic {{arguments}}', defaultArguments: '',
});
console.log(JSON.stringify({
  tokens: templates.map(template => [template, [...matchSnippetTemplateTokens(template)]]),
  inherited: [inherited, normalizeSnippetDefinitionInput(inherited)],
}));
