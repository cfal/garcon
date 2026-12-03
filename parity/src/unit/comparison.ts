import { childPath, firstDifference, isObject, type Difference, type Json } from '../wildcard.js';

// The legacy root Error marker did not say which way the call completed.
export function recordedErrorOutcome(result: Json): 'unrecorded' | 'returned' | 'rejected' | null {
  if (!isObject(result)) return null;
  switch (result.$) {
    case 'error': return 'unrecorded';
    case 'returned-error': return 'returned';
    case 'rejection': return 'rejected';
    default: return null;
  }
}

// Presence is checked separately: an absent key can match a recorded wildcard.
export function firstOrderDifference(expected: Json, actual: Json, path = '$'): Difference | null {
  if (Array.isArray(expected) && Array.isArray(actual)) {
    for (let index = 0; index < Math.min(expected.length, actual.length); index++) {
      const difference = firstOrderDifference(expected[index]!, actual[index]!, childPath(path, index));
      if (difference) return difference;
    }
  } else if (isObject(expected) && isObject(actual)) {
    const keys = Object.keys(expected).filter(key => Object.hasOwn(actual, key));
    const actualKeys = Object.keys(actual).filter(key => Object.hasOwn(expected, key));
    if (keys.some((key, index) => key !== actualKeys[index])) {
      return { path, kind: 'order', expected: JSON.stringify(keys), actual: JSON.stringify(actualKeys) };
    }
    for (const key of keys) {
      const difference = firstOrderDifference(expected[key]!, actual[key]!, childPath(path, key));
      if (difference) return difference;
    }
  }
  return null;
}

export function compareResult(expected: Json, capture: Json, path = '$'): Difference | null {
  const actualKind = recordedErrorOutcome(capture);
  const actual = recordedErrorOutcome(expected) === 'unrecorded' && isObject(capture)
    && (actualKind === 'returned' || actualKind === 'rejected') ? { ...capture, $: 'error' } : capture;
  return firstDifference(expected, actual, path) ?? firstOrderDifference(expected, actual, path);
}
