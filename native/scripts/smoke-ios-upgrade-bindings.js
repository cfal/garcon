import assert from 'node:assert/strict';

export function checkSeedScenes(scenes, oneUrl, twoUrl) {
  assert.ok(Array.isArray(scenes), 'Expected saved scenes array after Seed');
  assert.equal(scenes.length, 2, 'Expected two scene bindings after Seed');
  assert.ok(scenes.every(scene => typeof scene?.id === 'string' && scene.id.length > 0), 'Scene binding id must be a non-empty string');
  assert.equal(new Set(scenes.map(scene => scene.id)).size, 2, 'Scene bindings must have different IDs');
  const one = scenes.filter(scene => scene.last_url === oneUrl);
  const two = scenes.filter(scene => scene.last_url === twoUrl);
  assert.equal(one.length, 1, 'Expected one scene binding on route one');
  assert.equal(two.length, 1, 'Expected one scene binding on route two');
  assert.equal(typeof one[0].deployment_url, 'string', 'Route one scene must record deployment_url');
  assert.ok(one[0].deployment_url.length > 0, 'Route one deployment_url must be non-empty');
  return { one: one[0], two: two[0] };
}

export function checkUpgradedSceneBindings(seed, upgradedScenes, writtenUrl) {
  assert.ok(seed && typeof seed.one?.id === 'string' && typeof seed.one.deployment_url === 'string', 'Missing Seed scene bindings');
  assert.ok(Array.isArray(upgradedScenes), 'Expected upgraded scenes array');
  assert.ok(upgradedScenes.every(scene => typeof scene?.id === 'string' && scene.id.length > 0), 'Scene IDs must be non-empty strings');
  assert.equal(new Set(upgradedScenes.map(scene => scene.id)).size, upgradedScenes.length, 'Scene IDs must be unique');
  const retained = upgradedScenes.filter(scene => scene.id === seed.one.id);
  assert.equal(retained.length, 1, 'Saved route-one scene ID missing after Upgraded');
  assert.equal(retained[0].deployment_url, seed.one.deployment_url, 'Saved route-one deployment_url changed after Upgraded');
  assert.equal(retained[0].last_url, seed.one.last_url, 'Saved route-one last_url changed after Upgraded');
  const written = upgradedScenes.filter(scene => scene.id !== seed.one.id
    && scene.deployment_url === writtenUrl && scene.last_url === writtenUrl);
  assert.equal(written.length, 1, 'Expected one scene binding for the written deployment_url and last_url');
}
