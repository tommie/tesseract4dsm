// Opens DSM's own folder chooser (the one File Station and Control Panel
// use). The UI runs in an iframe inside DSM's desktop, so the chooser class
// and our app window are in the parent page.

/* eslint-disable @typescript-eslint/no-explicit-any */
function dsm(): any {
  try {
    return (window.parent as any)?.SYNO
  } catch {
    return undefined
  }
}

const APP = 'SYNO.SDS.tesseract4dsm.Application'

/** Whether the chooser is available (false outside DSM's desktop). */
export function canPickFolders(): boolean {
  const syno = dsm()
  return !!syno?.SDS?.Utils?.FileChooser?.Chooser && !!syno?.SDS?.AppMgr?.getByAppName(APP)?.[0]?.window
}

/**
 * The chooser's start folder for a field value: share-relative (the chooser
 * doesn't know volumes), and cut before the first part with a placeholder,
 * e.g. "/volume1/documents/$YYYY-$MM" opens at "/documents".
 */
export function startPath(value: string): string {
  const parts: string[] = []
  for (const p of value
    .trim()
    .split('/')
    .filter((p) => p.length > 0)) {
    if (p.includes('$')) break
    parts.push(p)
  }
  if (parts[0] && /^volume\d+$/.test(parts[0])) parts.shift()
  return parts.length ? `/${parts.join('/')}` : ''
}

/**
 * The chosen folder plus the placeholder part of the old value, so choosing
 * a new base for "/volume1/documents/$YYYY-$MM" keeps "/$YYYY-$MM".
 */
export function keepPlaceholders(chosen: string, old: string): string {
  const parts = old
    .trim()
    .split('/')
    .filter((p) => p.length > 0)
  const first = parts.findIndex((p) => p.includes('$'))
  return first < 0 ? chosen : [chosen.replace(/\/+$/, ''), ...parts.slice(first)].join('/')
}

/**
 * Lets the user choose a folder, starting at `current` if set; resolves to its full path (e.g.
 * "/volume1/documents/incoming"), or null if cancelled. The chooser browses
 * with the logged-in user's permissions, not the package's; saving checks
 * that the package can access the folder.
 */
export function pickFolder(title: string, current = ''): Promise<string | null> {
  const syno = dsm()
  const owner = syno.SDS.AppMgr.getByAppName(APP)[0].window
  return new Promise((resolve) => {
    let done = false
    const finish = (path: string | null) => {
      if (!done) {
        done = true
        resolve(path)
      }
    }
    const chooser = new syno.SDS.Utils.FileChooser.Chooser({
      owner,
      title,
      usage: { type: 'chooseDir' },
      gotoPath: startPath(current),
      folderToolbar: true,
      needrw: true,
      // Hide DSM's system folders (#recycle, #snapshot, @eaDir): never
      // sensible as input or output.
      treeFilter: (_tree: any, node: { spath?: string } | undefined) =>
        !/^[#@]/.test(node?.spath?.split('/').pop() ?? ''),
      listeners: {
        choose: (dialog: any, selection: { fullpath?: string }) => {
          finish(selection.fullpath ?? null)
          dialog.close()
        },
        close: () => finish(null),
      },
    })
    chooser.show()
  })
}
