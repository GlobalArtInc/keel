export const TABLE_STYLES = `
  table {
    width: 100%;
    border-collapse: collapse;
    font: var(--phx-text-14);
    color: var(--phx-ink);
  }
  th,
  td {
    padding: 10px 12px 10px 0;
    text-align: left;
    vertical-align: top;
    border-bottom: 1px solid var(--phx-line);
    overflow-wrap: anywhere;
  }
  tbody tr:last-child td {
    border-bottom: 0;
  }
  th:last-child,
  td:last-child {
    padding-right: 0;
  }
  th {
    font-weight: 400;
    color: var(--phx-ink-muted);
  }
`;
