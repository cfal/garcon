import { expect, test } from 'bun:test';
import { ghRepositoryIdentity, sameGhRepository } from '../gh-identity.js';
import { validateGhRequest } from '../git-request-validation.js';

const repository = { host: 'github.example.invalid', nameWithOwner: 'acme/app' };

test('repository identity includes the host and agrees with the canonical URL', () => {
  expect(ghRepositoryIdentity({ nameWithOwner: 'Acme/App', url: 'https://GitHub.example.invalid/Acme/App/' })).toEqual(repository);
  expect(sameGhRepository(repository, { ...repository, nameWithOwner: 'Acme/App' })).toBe(true);
  expect(sameGhRepository(repository, { ...repository, host: 'another.example.invalid' })).toBe(false);
  for (const url of ['https://github.example.invalid/other/app', 'https://viewer@github.example.invalid/acme/app', 'http://github.example.invalid/acme/app']) {
    expect(ghRepositoryIdentity({ nameWithOwner: 'acme/app', url })).toBeNull();
  }
});

test('GitHub lists by project and requires repository identity for detail', () => {
  const projectPath = '/work/app';
  expect(() => validateGhRequest('listPullRequests', { projectPath })).not.toThrow();
  expect(() => validateGhRequest('listPullRequests', { projectPath, repository })).toThrow();
  const request = { projectPath, number: 7 };
  expect(() => validateGhRequest('getPullRequest', { ...request, repository })).not.toThrow();
  expect(() => validateGhRequest('getPullRequest', request)).toThrow();
  expect(() => validateGhRequest('getPullRequest', { ...request, repository: { ...repository, host: '--invalid' } })).toThrow();
});
