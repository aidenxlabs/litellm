import '@testing-library/jest-dom/vitest';
import { configure } from '@testing-library/react';

// The suites run against a real gateway process; a first read of a page is a few round trips to a
// database, which the library's one second default does not allow on a loaded machine.
configure({ asyncUtilTimeout: 10_000 });

// jsdom has no layout and no media queries: a window is as wide as it needs to be.
window.matchMedia = (media) => {
  const nothing = () => undefined;
  return Object.assign(new EventTarget(), {
    matches: false,
    media,
    onchange: null,
    addListener: nothing,
    removeListener: nothing,
  });
};

// Nor does it scroll.
Element.prototype.scrollIntoView = () => undefined;
