import { useSyncExternalStore } from 'react';
import type { ReactNode } from 'react';

import { Text } from './Text';

export interface Column<Row> {
  key: string;
  header: string;
  render: (row: Row) => ReactNode;
}

interface DataTableProps<Row> {
  caption: string;
  columns: readonly Column<Row>[];
  rows: readonly Row[];
  rowKey: (row: Row) => string;
  empty: string;
}

const NARROW = '(max-width: 60rem)';

/** Whether the window has no room for more than a name, a state and the actions of a row side by side. */
export function useNarrow(): boolean {
  return useSyncExternalStore(
    (changed) => {
      const query = window.matchMedia(NARROW);
      query.addEventListener('change', changed);
      return () => query.removeEventListener('change', changed);
    },
    () => window.matchMedia(NARROW).matches,
  );
}

/** The box a table scrolls in: a long or wide one moves under a header row that stays in view and
 * never widens the page. It takes the focus, so that the keyboard can scroll it. */
export function TableScroll({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="table-scroll" role="group" aria-label={label} tabIndex={0}>
      {children}
    </div>
  );
}

/** The name of a table. A request path is no name to read: it is left to a screen reader, which tells
 * the tables apart by it. */
export function TableCaption({ children }: { children: string }) {
  return (
    <caption className={children.startsWith('/') ? 'visually-hidden' : undefined}>
      <Text>{children}</Text>
    </caption>
  );
}

export function DataTable<Row>({ caption, columns, rows, rowKey, empty }: DataTableProps<Row>) {
  return (
    <TableScroll label={caption}>
      <table>
        <TableCaption>{caption}</TableCaption>
        <thead>
          <tr>
            {columns.map((column) => (
              <th key={column.key} scope="col">
                <Text>{column.header}</Text>
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.length === 0 ? (
            <tr>
              <td colSpan={columns.length}>
                <Text>{empty}</Text>
              </td>
            </tr>
          ) : (
            rows.map((row) => (
              <tr key={rowKey(row)}>
                {columns.map((column) => (
                  <td key={column.key}>{column.render(row)}</td>
                ))}
              </tr>
            ))
          )}
        </tbody>
      </table>
    </TableScroll>
  );
}
