import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { moved, readFavourites, readVisits, visited, writeFavourites, writeVisits } from './navMemory';
import type { Visit } from './navMemory';

const STANDARD = [{ page: 'api-keys' }, { page: 'usage' }, { group: 'models' }, { group: 'monitoring' }];
const FAVOURITES = 'litellm.console.nav.favourites.ana';
const VISITS = 'litellm.console.nav.visits.ana';

describe('navMemory', () => {
  beforeEach(() => window.localStorage.clear());
  afterEach(() => vi.restoreAllMocks());

  it('starts with the standard favourites and no visit', () => {
    expect(readFavourites('ana')).toEqual(STANDARD);
    expect(readVisits('ana')).toEqual([]);
  });

  it('keeps what each reader chose apart', () => {
    writeFavourites('ana', [{ page: 'teams' }]);
    writeVisits('ana', [{ page: 'logs' }]);
    expect(readFavourites('ana')).toEqual([{ page: 'teams' }]);
    expect(readVisits('ana')).toEqual([{ page: 'logs' }]);
    expect(readFavourites('bo')).toEqual(STANDARD);
    expect(readVisits('bo')).toEqual([]);
  });

  it('keeps a list its reader emptied empty', () => {
    writeFavourites('ana', []);
    expect(readFavourites('ana')).toEqual([]);
  });

  it.each(['{', 'null', '{}', '[1]', '[null]', '[{}]', '[{"page":"no-such-page"}]', '[{"group":"no-such-group"}]', '[{"page":7}]'])(
    'reads %s as nothing kept',
    (stored) => {
      window.localStorage.setItem(FAVOURITES, stored);
      window.localStorage.setItem(VISITS, stored);
      expect(readFavourites('ana')).toEqual(STANDARD);
      expect(readVisits('ana')).toEqual([]);
    },
  );

  it('reads a visit with a section that is no text as nothing kept', () => {
    window.localStorage.setItem(VISITS, '[{"page":"admin-panel","section":7}]');
    expect(readVisits('ana')).toEqual([]);
  });

  it('works without storage', () => {
    const refuse = () => {
      throw new DOMException('denied', 'SecurityError');
    };
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(refuse);
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(refuse);
    expect(() => writeFavourites('ana', [{ page: 'teams' }])).not.toThrow();
    expect(() => writeVisits('ana', [{ page: 'teams' }])).not.toThrow();
    expect(readFavourites('ana')).toEqual(STANDARD);
    expect(readVisits('ana')).toEqual([]);
  });

  it('holds the last four pages, the latest first', () => {
    const walked = ['home', 'usage', 'logs', 'teams', 'users'].reduce<readonly Visit[]>((list, page) => visited(list, { page }), []);
    expect(walked).toEqual([{ page: 'users' }, { page: 'teams' }, { page: 'logs' }, { page: 'usage' }]);
  });

  it('moves a page that is visited again to the front, with the section it was left at', () => {
    const list = [{ page: 'logs' }, { page: 'admin-panel', section: 'sso' }, { page: 'home' }];
    expect(visited(list, { page: 'admin-panel', section: 'logging' })).toEqual([
      { page: 'admin-panel', section: 'logging' },
      { page: 'logs' },
      { page: 'home' },
    ]);
  });

  it('moves one entry by one place, and none past the ends', () => {
    expect(moved(['a', 'b', 'c'], 1, -1)).toEqual(['b', 'a', 'c']);
    expect(moved(['a', 'b', 'c'], 1, 1)).toEqual(['a', 'c', 'b']);
    expect(moved(['a', 'b', 'c'], 0, -1)).toEqual(['a', 'b', 'c']);
    expect(moved(['a', 'b', 'c'], 2, 1)).toEqual(['a', 'b', 'c']);
  });
});
