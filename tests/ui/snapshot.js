export async function serveSnapshot(page, workspace) {
  const changes = Object.entries(workspace).flatMap(([collection, items]) => items.map((value, index) => ({
    kind: collection.slice(0, -1), id: value.id, version: '1', position: String((index + 1) * 1024), deleted: false, value,
  })));
  const baseline = {
    generation: '0619fc95-e7dc-4353-b69d-8ffdf2e1a77a', scope: { type: 'personal' },
    readId: '675f88da-02c8-483e-a97a-678ddfc15425', pageIndex: 0, through: '1',
    metadata: [], nextPage: null, cursor: 'cursor-1',
  };
  await page.route('**/api/v2/snapshot', route => route.fulfill({ json: { ...baseline, mode: 'snapshot', changes } }));
  await page.route('**/api/v2/changes?*', route => route.fulfill({ json: { ...baseline, mode: 'changes', changes: [] } }));
}
