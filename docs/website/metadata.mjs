import { execFileSync } from 'node:child_process';

export const site = 'https://docs.garconcode.com';
export const repository = 'https://github.com/cfal/garcon';
export const languages = {
  root: { label: 'English', lang: 'en' },
  'zh-cn': { label: '简体中文', lang: 'zh-CN' },
  'zh-tw': { label: '繁體中文', lang: 'zh-TW' },
  ja: { label: '日本語', lang: 'ja' },
  vi: { label: 'Tiếng Việt', lang: 'vi' },
  es: { label: 'Español', lang: 'es' },
};
export const translations = Object.keys(languages).filter((prefix) => prefix !== 'root');
export const sourceRef = process.env.GARCON_DOCS_REF ?? execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();

if (!/^[a-f0-9]{40}$/.test(sourceRef)) {
  throw new Error('GARCON_DOCS_REF must be a full lowercase Git commit SHA');
}
