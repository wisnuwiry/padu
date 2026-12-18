import type { ActivityItem, AgentSession } from './generated'

export type AssistantResponseFooter = {
  content: string
  timestamp: number
}

export type Translator = (key: string, params?: Record<string, string | number>) => string

export function userMessageRewindTurnCount(
  session: AgentSession,
  message: AgentSession['messages'][number],
  availableRetainedTurnCounts: ReadonlySet<number>,
): number | null {
  if (message.role !== 'user' || !['idle', 'failed'].includes(session.status)) return null
  const turn = message.turn_id
    ? session.turns.find((candidate) => candidate.id === message.turn_id)
    : undefined
  if (!turn) return null
  const retainedTurnCount = Math.max(0, turn.turn_count - 1)
  if (!availableRetainedTurnCounts.has(retainedTurnCount)) return null
  const rollbackTurns = session.turns
    .slice(retainedTurnCount)
    .filter((candidate) => candidate.provider_turn_started)
    .length
  if (rollbackTurns > 0 && !session.provider_cursor) return null
  return turn.turn_count
}

export function activitySummary(activities: ActivityItem[], t?: Translator) {
  const counts = new Map<ActivityItem['kind'], number>()
  for (const activity of activities) {
    counts.set(activity.kind, (counts.get(activity.kind) ?? 0) + 1)
  }
  const parts = [...counts].map(([kind, count]) => t
    ? t('activity.count', { count, activity: t(activityNounKey(kind, count)) })
    : `${count} ${activityNoun(kind, count)}`)
  const joined = parts.join(' · ')
  return t
    ? t(activities.some((activity) => !activity.complete) ? 'activity.running' : 'activity.ran', { activities: joined })
    : `${activities.some((activity) => !activity.complete) ? 'Running' : 'Ran'} ${joined}`
}

export function activityGroupIsLive(
  liveTurn: boolean,
  latestBlock: boolean,
  afterMessage: number,
  messageCount: number,
) {
  return liveTurn && latestBlock && afterMessage === messageCount
}

export function activityHeaderTitle(activities: ActivityItem[], liveGroup: boolean, t?: Translator) {
  const latest = liveGroup ? activities.at(-1) : undefined
  if (latest) return latest.reasoning ? reasoningTitle(latest, t) : activityDisplayTitle(latest, t)
  return activitySummary(activities, t)
}

export function reasoningTitle(activity: ActivityItem, t?: Translator) {
  const reasoning = activity.reasoning
  if (!reasoning) return activity.title
  if (!activity.complete) return t ? t('transcript.thinking') : 'Thinking'
  const seconds = Math.max(1, Math.ceil((reasoning.finished_at_ms - reasoning.started_at_ms) / 1_000))
  return t
    ? t('transcript.thought_for', { duration: formatDuration(seconds, t) })
    : `Thought for ${formatDuration(seconds)}`
}

export function activityDisplayTitle(activity: ActivityItem, t?: Translator) {
  const target = activity.display_target?.trim() || null
  switch (activity.kind) {
    case 'fileChange': {
      const changes = activity.file_changes ?? []
      const subject = changes.length === 1
        ? pathName(changes[0]!.path)
        : changes.length > 1
          ? t ? t('activity.file_count', { count: changes.length }) : `${changes.length} files`
          : null
      if (!subject && !isGenericActivityTitle(activity)) return activity.title
      const creating = activityIsFileCreation(activity)
      const params = subject ? { file: subject } : undefined
      if (!activity.complete) {
        return t
          ? t(creating
            ? (subject ? 'activity.creating_named_file' : 'activity.creating_files')
            : (subject ? 'activity.editing_named_file' : 'activity.editing_files'), params)
          : creating
            ? (subject ? `Creating ${subject}` : 'Creating files')
            : (subject ? `Editing ${subject}` : 'Editing files')
      }
      if (activity.failed) {
        return t
          ? t(creating
            ? (subject ? 'activity.create_failed_named_file' : 'activity.create_failed')
            : (subject ? 'activity.edit_failed_named_file' : 'activity.edit_failed'), params)
          : creating
            ? (subject ? `Failed to create ${subject}` : 'Failed to create files')
            : (subject ? `Failed to edit ${subject}` : 'Failed to edit files')
      }
      return t
        ? t(creating
          ? (subject ? 'activity.created_named_file' : 'activity.created_files')
          : (subject ? 'activity.edited_named_file' : 'activity.edited_files'), params)
        : creating
          ? (subject ? `Created ${subject}` : 'Created files')
          : (subject ? `Edited ${subject}` : 'Edited files')
    }
    case 'fileRead': {
      const file = target ? pathName(target) : null
      if (!file && !isGenericActivityTitle(activity)) return activity.title
      if (!activity.complete) return t
        ? t(file ? 'activity.reading_named_file' : 'activity.reading_file', file ? { file } : undefined)
        : file ? `Reading ${file}` : 'Reading file'
      if (activity.failed) return t
        ? t(file ? 'activity.read_named_file_failed' : 'activity.read_file_failed', file ? { file } : undefined)
        : file ? `Failed to read ${file}` : 'Failed to read file'
      return t
        ? t(file ? 'activity.read_named_file' : 'activity.read_file_completed', file ? { file } : undefined)
        : file ? `Read ${file}` : 'Read file'
    }
    case 'fileSearch': {
      if (!target && !isGenericActivityTitle(activity)) return activity.title
      if (!activity.complete) return t
        ? t(target ? 'activity.searching_files_for' : 'activity.searching_files', target ? { query: target } : undefined)
        : target ? `Searching files for ${target}` : 'Searching files'
      if (activity.failed) return t
        ? t(target ? 'activity.file_search_failed_for' : 'activity.file_search_failed', target ? { query: target } : undefined)
        : target ? `Failed to search files for ${target}` : 'Failed to search files'
      return t
        ? t(target ? 'activity.searched_files_for' : 'activity.searched_files', target ? { query: target } : undefined)
        : target ? `Searched files for ${target}` : 'Searched files'
    }
    case 'fileList': {
      const directory = target ? pathName(target) : null
      if (!directory && !isGenericActivityTitle(activity)) return activity.title
      if (!activity.complete) return t
        ? t(directory ? 'activity.listing_files_in' : 'activity.listing_files', directory ? { directory } : undefined)
        : directory ? `Listing files in ${directory}` : 'Listing files'
      if (activity.failed) return t
        ? t(directory ? 'activity.file_list_failed_in' : 'activity.file_list_failed', directory ? { directory } : undefined)
        : directory ? `Failed to list files in ${directory}` : 'Failed to list files'
      return t
        ? t(directory ? 'activity.listed_files_in' : 'activity.listed_files', directory ? { directory } : undefined)
        : directory ? `Listed files in ${directory}` : 'Listed files'
    }
    case 'command':
      if (activity.display_description?.trim()) {
        if (!activity.complete) return t
          ? t('activity.running_described_command', { description: activity.display_description })
          : `Running command: ${activity.display_description}`
        return activity.failed
          ? t
            ? t('activity.described_command_failed', { description: activity.display_description })
            : `Command failed: ${activity.display_description}`
          : t
            ? t('activity.ran_described_command', { description: activity.display_description })
            : `Ran command: ${activity.display_description}`
      }
      if (target) {
        if (!activity.complete) return t ? t('activity.running_named_command', { command: target }) : `Running ${target}`
        return activity.failed
          ? t ? t('activity.named_command_failed', { command: target }) : `Command failed: ${target}`
          : t ? t('activity.ran_named_command', { command: target }) : `Ran ${target}`
      }
      if (!isGenericActivityTitle(activity)) return activity.title
      if (!activity.complete) return t ? t('activity.running_command') : 'Running command'
      return activity.failed
        ? t ? t('activity.command_failed') : 'Command failed'
        : t ? t('activity.ran_command') : 'Ran command'
    case 'search':
      if (target) {
        if (!activity.complete) return t ? t('activity.searching_web_for', { query: target }) : `Searching the web for ${target}`
        return activity.failed
          ? t ? t('activity.web_search_failed_for', { query: target }) : `Failed to search the web for ${target}`
          : t ? t('activity.searched_web_for', { query: target }) : `Searched the web for ${target}`
      }
      if (!isGenericActivityTitle(activity)) return activity.title
      if (!activity.complete) return t ? t('activity.searching_web') : 'Searching the web'
      return activity.failed
        ? t ? t('activity.web_search_failed') : 'Failed to search the web'
        : t ? t('activity.searched_the_web') : 'Searched the web'
    case 'plan':
      if (!isGenericActivityTitle(activity)) return activity.title
      if (!activity.complete) return t ? t('activity.updating_plan') : 'Updating plan'
      return activity.failed
        ? t ? t('activity.plan_update_failed') : 'Failed to update plan'
        : t ? t('activity.updated_plan') : 'Updated plan'
    case 'tool':
      return activityToolDisplayName(activity, t)
    case 'reasoning':
      return activity.title
  }
}

const FILE_CREATION_TOOLS = new Set([
  'create',
  'createfile',
  'clientcreatefile',
  'newfile',
  'writetofile',
])

/// Mirrors `ActivityItem::creates_file`: `create_file` and `edit_file` both
/// classify as a file change, so the tool name in the title is the intent.
export function activityIsFileCreation(activity: ActivityItem): boolean {
  if (activity.kind !== 'fileChange') return false
  const compact = toolNameLeaf(activity.title)
    .replace(/[\s_-]+/g, '')
    .toLocaleLowerCase()
    .replace(/^running/, '')
    .replace(/^run/, '')
  return FILE_CREATION_TOOLS.has(compact)
}

export function activityActionLabel(activity: ActivityItem, t?: Translator) {
  if (isAskUserQuestion(activity)) {
    return t ? t('activity.ask_questions') : 'Ask questions'
  }
  const key = activity.kind === 'reasoning'
    ? 'activity.action_think'
    : activity.kind === 'command'
      ? 'activity.action_run'
      : activity.kind === 'fileChange'
        ? activityIsFileCreation(activity) ? 'activity.action_create' : 'activity.action_edit'
        : activity.kind === 'fileRead'
          ? 'activity.action_read'
          : activity.kind === 'fileSearch' || activity.kind === 'search'
            ? 'activity.action_search'
            : activity.kind === 'fileList'
              ? 'activity.action_list'
              : activity.kind === 'plan'
                ? 'activity.action_plan'
                : 'activity.tool'
  if (t) return t(key)
  return {
    'activity.action_think': 'Think',
    'activity.action_run': 'Run',
    'activity.action_create': 'Create',
    'activity.action_edit': 'Edit',
    'activity.action_read': 'Read',
    'activity.action_search': 'Search',
    'activity.action_list': 'List',
    'activity.action_plan': 'Plan',
    'activity.tool': 'Tool',
  }[key]!
}

export function activityRowDetail(activity: ActivityItem, t?: Translator) {
  const customTitle = !isGenericActivityTitle(activity) ? activity.title : ''
  switch (activity.kind) {
    case 'reasoning':
      return reasoningTitle(activity, t)
    case 'command':
      return activity.display_description?.trim() || activity.display_target?.trim() || customTitle
    case 'fileChange': {
      const changes = activity.file_changes ?? []
      if (changes.length === 1) return pathName(changes[0]!.path)
      if (changes.length > 1) return t
        ? t('activity.file_count', { count: changes.length })
        : `${changes.length} files`
      return customTitle
    }
    case 'fileRead':
    case 'fileList':
      return activity.display_target?.trim()
        ? pathName(activity.display_target)
        : customTitle
    case 'fileSearch':
      return activityDisplayTitle(activity, t)
    case 'search':
      return activity.display_target?.trim()
        ? t
          ? t('activity.search_for', { query: activity.display_target })
          : `Search for ${activity.display_target}`
        : customTitle
    case 'plan':
      return customTitle
    case 'tool':
      if (isAskUserQuestion(activity)) return ''
      return activity.display_target?.trim() || !isGenericActivityTitle(activity)
        ? activityToolDisplayName(activity, t)
        : ''
  }
}

export type ActivityDisclosureSection = {
  kind: 'command' | 'arguments' | 'output' | 'detail'
  label: string | null
  content: string
}

export function activityShowsDiff(activity: ActivityItem): boolean {
  if (activity.kind !== 'fileChange') return false
  if (activity.file_changes?.some((change) => Boolean(change.diff))) return true
  if (!activity.arguments) return false
  try {
    const parsed = JSON.parse(activity.arguments)
    if (parsed && typeof parsed === 'object') {
      const hasOld = extractStringKey(parsed, [
        'oldString', 'old_string', 'oldStr', 'old_str', 'oldText', 'old_text', 'oldContent', 'old_content', 'oldSource', 'old_source',
      ]) !== null
      const hasNew = extractStringKey(parsed, [
        'newString', 'new_string', 'newStr', 'new_str', 'newText', 'new_text', 'newContent', 'new_content', 'newSource', 'new_source',
      ]) !== null
      if (hasOld && hasNew) return true
    }
  } catch {
    // ignore
  }
  return false
}

export type ActivityDiffLineKind = 'fileHeader' | 'hunkHeader' | 'gap' | 'context' | 'addition' | 'deletion'

export interface ActivityDiffLine {
  kind: ActivityDiffLineKind
  content: string
  oldLine?: number | null
  newLine?: number | null
  filePath?: string
  additions?: number
  deletions?: number
}

export interface ActivityDiffSnapshot {
  lines: ActivityDiffLine[]
  hiddenRows: number
}

const MAX_ACTIVITY_DIFF_ROWS = 400

export function activityDiffSnapshot(activity: ActivityItem): ActivityDiffSnapshot {
  if (activity.kind !== 'fileChange') {
    return { lines: [], hiddenRows: 0 }
  }

  const lines: ActivityDiffLine[] = []

  // 1. Try from activity.file_changes
  const changesWithDiff = activity.file_changes?.filter((change) => Boolean(change.diff)) ?? []
  if (changesWithDiff.length > 0) {
    const showFileHeaders = changesWithDiff.length > 1
    for (const change of changesWithDiff) {
      if (showFileHeaders) {
        lines.push({
          kind: 'fileHeader',
          content: change.path,
          filePath: change.path,
          additions: change.additions ?? 0,
          deletions: change.deletions ?? 0,
        })
      }

      const diffText = change.diff ?? ''
      let oldLine = 0
      let newLine = 0
      let positioned = true

      for (const raw of diffText.split('\n')) {
        if (!raw) continue
        if (raw.startsWith('@@')) {
          const match = /^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/.exec(raw)
          if (match) {
            positioned = true
            oldLine = parseInt(match[1]!, 10)
            newLine = parseInt(match[2]!, 10)
            lines.push({
              kind: 'hunkHeader',
              content: raw.trim(),
            })
          } else {
            positioned = false
            lines.push({
              kind: 'hunkHeader',
              content: '',
            })
          }
          continue
        }

        const marker = raw[0]
        const content = raw.slice(1)
        if (marker === ' ') {
          lines.push({
            kind: 'context',
            content,
            oldLine: positioned ? oldLine : null,
            newLine: positioned ? newLine : null,
          })
          oldLine++
          newLine++
        } else if (marker === '-') {
          lines.push({
            kind: 'deletion',
            content,
            oldLine: positioned ? oldLine : null,
            newLine: null,
          })
          oldLine++
        } else if (marker === '+') {
          lines.push({
            kind: 'addition',
            content,
            oldLine: null,
            newLine: positioned ? newLine : null,
          })
          newLine++
        }
      }
    }
  } else if (activity.arguments) {
    // 2. Synthesize from arguments (oldString & newString)
    try {
      const parsed = JSON.parse(activity.arguments)
      if (parsed && typeof parsed === 'object') {
        const oldStr = extractStringKey(parsed, [
          'oldString', 'old_string', 'oldStr', 'old_str', 'oldText', 'old_text', 'oldContent', 'old_content', 'oldSource', 'old_source',
        ])
        const newStr = extractStringKey(parsed, [
          'newString', 'new_string', 'newStr', 'new_str', 'newText', 'new_text', 'newContent', 'new_content', 'newSource', 'new_source',
        ])
        if (oldStr !== null && newStr !== null) {
          const oldLines = oldStr.split('\n')
          const newLines = newStr.split('\n')

          let prefixCount = 0
          while (
            prefixCount < oldLines.length &&
            prefixCount < newLines.length &&
            oldLines[prefixCount] === newLines[prefixCount]
          ) {
            prefixCount++
          }

          let suffixCount = 0
          while (
            suffixCount < (oldLines.length - prefixCount) &&
            suffixCount < (newLines.length - prefixCount) &&
            oldLines[oldLines.length - 1 - suffixCount] === newLines[newLines.length - 1 - suffixCount]
          ) {
            suffixCount++
          }

          lines.push({ kind: 'hunkHeader', content: '' })

          for (let i = 0; i < prefixCount; i++) {
            lines.push({ kind: 'context', content: oldLines[i]! })
          }
          for (let i = prefixCount; i < oldLines.length - suffixCount; i++) {
            lines.push({ kind: 'deletion', content: oldLines[i]! })
          }
          for (let i = prefixCount; i < newLines.length - suffixCount; i++) {
            lines.push({ kind: 'addition', content: newLines[i]! })
          }
          for (let i = oldLines.length - suffixCount; i < oldLines.length; i++) {
            lines.push({ kind: 'context', content: oldLines[i]! })
          }
        }
      }
    } catch {
      // ignore
    }
  }

  const hiddenRows = Math.max(0, lines.length - MAX_ACTIVITY_DIFF_ROWS)
  return {
    lines: lines.slice(0, MAX_ACTIVITY_DIFF_ROWS),
    hiddenRows,
  }
}

function extractStringKey(obj: Record<string, unknown>, keys: string[]): string | null {
  for (const key of keys) {
    const val = obj[key]
    if (typeof val === 'string') return val
  }
  return null
}

export function cleanFileReadOutput(raw: string): string {
  let text = raw
  const contentMatch = text.match(/<content>([\s\S]*?)<\/content>/)
  if (contentMatch && contentMatch[1] !== undefined) {
    text = contentMatch[1]
  } else {
    const entriesMatch = text.match(/<entries>([\s\S]*?)<\/entries>/)
    if (entriesMatch && entriesMatch[1] !== undefined) {
      text = entriesMatch[1]
    } else {
      const start = text.indexOf('<content>')
      if (start !== -1) {
        text = text.slice(start + '<content>'.length)
      }
      const end = text.lastIndexOf('</content>')
      if (end !== -1) {
        text = text.slice(0, end)
      }
    }
  }

  const lines = text.split('\n')
  const result: string[] = []

  for (const line of lines) {
    const trimmed = line.trim()
    if (
      (trimmed.startsWith('<path>') && trimmed.includes('</path>')) ||
      (trimmed.startsWith('<type>') && trimmed.includes('</type>')) ||
      trimmed === '<content>' ||
      trimmed === '</content>' ||
      trimmed === '<entries>' ||
      trimmed === '</entries>' ||
      trimmed.startsWith('<system-reminder>') ||
      trimmed.endsWith('</system-reminder>')
    ) {
      continue
    }

    if (isFileReadNotice(trimmed)) {
      continue
    }

    result.push(stripLineNumberPrefix(line))
  }

  while (result.length > 0 && result[0]!.trim() === '') {
    result.shift()
  }
  while (result.length > 0 && result[result.length - 1]!.trim() === '') {
    result.pop()
  }

  return result.join('\n')
}

function isFileReadNotice(trimmed: string): boolean {
  let s = trimmed
  if (s.startsWith('(')) s = s.slice(1)
  if (s.endsWith(')')) s = s.slice(0, -1)
  s = s.trim()

  if (
    s.startsWith('End of file') ||
    s.startsWith('Showing lines') ||
    s.startsWith('Output capped at') ||
    s.startsWith('Use offset=')
  ) {
    return true
  }

  if (
    trimmed.includes('to continue.)') ||
    trimmed.includes('to continue)') ||
    trimmed.includes('Use offset=')
  ) {
    return true
  }

  if (trimmed.includes('Showing lines') && trimmed.includes('of')) {
    return true
  }

  if (/^\d+\s+entries$/i.test(s)) {
    return true
  }

  if (trimmed.startsWith('(') && (trimmed.includes('lines') || trimmed.includes('offset')) && trimmed.endsWith(')')) {
    return true
  }

  return false
}

function stripLineNumberPrefix(line: string): string {
  const trimmed = line.trimStart()
  const colonIndex = trimmed.indexOf(':')
  if (colonIndex > 0) {
    const num = trimmed.slice(0, colonIndex)
    if (/^\d+$/.test(num)) {
      const rest = trimmed.slice(colonIndex + 1)
      return rest.startsWith(' ') ? rest.slice(1) : rest
    }
  }
  const pipeIndex = trimmed.indexOf('│ ')
  if (pipeIndex > 0) {
    const num = trimmed.slice(0, pipeIndex).trim()
    if (/^\d+$/.test(num)) {
      return trimmed.slice(pipeIndex + 2)
    }
  }
  const vbarIndex = trimmed.indexOf('| ')
  if (vbarIndex > 0) {
    const num = trimmed.slice(0, vbarIndex).trim()
    if (/^\d+$/.test(num)) {
      return trimmed.slice(vbarIndex + 2)
    }
  }
  return line
}

export function activityDisclosureSections(activity: ActivityItem, t?: Translator): ActivityDisclosureSection[] {
  const sections: ActivityDisclosureSection[] = []
  if (activity.kind === 'command') {
    const command = activity.arguments?.trim() || activity.display_target?.trim()
    const output = activity.output?.trim()
    if (command) sections.push({ kind: 'command', label: t ? t('activity.command_detail') : 'Command', content: command })
    if (output) sections.push({ kind: 'output', label: t ? t('activity.output') : 'Output', content: output })
    else if (activity.image_urls?.length) sections.push({ kind: 'output', label: t ? t('activity.output') : 'Output', content: '' })
    return sections
  }
  const showsDiff = activityShowsDiff(activity)
  const argumentsText = activity.arguments?.trim()
  const rawOutput = activity.output?.trim()
  const output = (activity.kind === 'fileRead' || (rawOutput && (rawOutput.includes('<content>') || (rawOutput.includes('<path>') && rawOutput.includes('</path>'))))) && !activity.failed
    ? (rawOutput ? cleanFileReadOutput(rawOutput) : '')
    : rawOutput
  if (argumentsText && !showsDiff && activity.kind !== 'fileRead') {
    sections.push({ kind: 'arguments', label: t ? t('activity.arguments') : 'Arguments', content: argumentsText })
  }
  if (output && (!showsDiff || activity.failed)) {
    sections.push({ kind: 'output', label: t ? t('activity.output') : 'Output', content: output })
  } else if (activity.image_urls?.length) {
    sections.push({ kind: 'output', label: t ? t('activity.output') : 'Output', content: '' })
  }
  const detail = activity.detail?.trim()
  if (!sections.length && detail) sections.push({ kind: 'detail', label: null, content: detail })
  return sections
}

export function activitySectionLanguage(
  activity: ActivityItem,
  sectionKind: ActivityDisclosureSection['kind'],
  content: string,
): string | null {
  switch (sectionKind) {
    case 'command':
      return 'shell'
    case 'arguments': {
      const trimmed = content.trim()
      if ((trimmed.startsWith('{') && trimmed.endsWith('}')) || (trimmed.startsWith('[') && trimmed.endsWith(']'))) {
        return 'json'
      }
      return null
    }
    case 'output': {
      if (activity.kind === 'fileRead') {
        const target = activity.display_target?.trim()
        if (target) {
          const ext = target.split('/').at(-1)?.split('.').at(-1)?.toLowerCase()
          if (ext) return ext
        }
        return null
      }
      const trimmed = content.trim()
      if ((trimmed.startsWith('{') && trimmed.endsWith('}')) || (trimmed.startsWith('[') && trimmed.endsWith(']'))) {
        return 'json'
      }
      return null
    }
    default:
      return null
  }
}

export function activityPreview(activity: ActivityItem, t?: Translator) {
  const detail = activity.detail?.trim() ?? ''
  if (detail.toLocaleLowerCase() === 'failed') {
    const firstOutputLine = activity.output?.split('\n').find((line) => line.trim())?.trim()
    if (firstOutputLine) return firstOutputLine
  }
  if ((!detail || detail.toLocaleLowerCase() === 'failed') && activity.image_urls?.length) {
    return t ? t('activity.image_output') : 'Image output'
  }
  return detail
}

export function activityFileChangeStats(activity: ActivityItem) {
  if (activity.kind !== 'fileChange' || !activity.complete || activity.failed) return null
  const changes = activity.file_changes ?? []
  if (!changes.length || changes.some((change) => change.additions == null || change.deletions == null)) {
    return null
  }
  return {
    additions: changes.reduce((total, change) => total + change.additions!, 0),
    deletions: changes.reduce((total, change) => total + change.deletions!, 0),
  }
}

/** The file an activity acts on, when it acts on exactly one. Mirrors the
 * desktop row: a multi-file patch has no single subject, so it keeps the
 * kind's own icon. */
export function activityFilePath(activity: ActivityItem): string | null {
  if (activity.kind === 'fileChange') {
    const changes = activity.file_changes ?? []
    return changes.length === 1 ? changes[0]!.path : null
  }
  if (activity.kind === 'fileRead') return activity.display_target ?? null
  return null
}

/** Rows an expanded activity group previews before it offers "show more". */
export const ACTIVITY_PREVIEW_LIMIT = 4

/** The slice of activities an expanded group shows before the user asks for
 * all of them. A live group previews its newest rows so running work stays in
 * view; a settled group previews the first, since it reads from the top. */
export function activityPreviewWindow(
  total: number,
  liveGroup: boolean,
  showAll: boolean,
): { start: number; end: number } {
  if (showAll || total <= ACTIVITY_PREVIEW_LIMIT) return { start: 0, end: total }
  return liveGroup
    ? { start: total - ACTIVITY_PREVIEW_LIMIT, end: total }
    : { start: 0, end: ACTIVITY_PREVIEW_LIMIT }
}

export function turnFoldLabel(turn: AgentSession['turns'][number], t?: Translator) {
  const seconds = Math.max(1, (turn.completed_at ?? Math.floor(Date.now() / 1_000)) - turn.started_at)
  if (t) {
    return t(turn.status === 'interrupted' ? 'transcript.you_stopped_after' : 'transcript.worked_for', {
      duration: formatDuration(seconds, t),
    })
  }
  return turn.status === 'interrupted'
    ? `You stopped after ${formatDuration(seconds)}`
    : `Worked for ${formatDuration(seconds)}`
}

export function formatDuration(seconds: number, t?: Translator) {
  if (seconds < 60) return t
    ? t(seconds === 1 ? 'duration.second' : 'duration.seconds', { count: seconds })
    : `${seconds} ${seconds === 1 ? 'second' : 'seconds'}`
  if (seconds < 3_600) {
    const minutes = Math.floor(seconds / 60)
    const remaining = seconds % 60
    const first = t
      ? t(minutes === 1 ? 'duration.minute' : 'duration.minutes', { count: minutes })
      : `${minutes} ${minutes === 1 ? 'minute' : 'minutes'}`
    return remaining
      ? t
        ? t('duration.two_units', {
            first,
            second: t(remaining === 1 ? 'duration.second' : 'duration.seconds', { count: remaining }),
          })
        : `${first} ${remaining} ${remaining === 1 ? 'second' : 'seconds'}`
      : first
  }
  const hours = Math.floor(seconds / 3_600)
  const minutes = Math.floor((seconds % 3_600) / 60)
  const first = t
    ? t(hours === 1 ? 'duration.hour' : 'duration.hours', { count: hours })
    : `${hours} ${hours === 1 ? 'hour' : 'hours'}`
  return minutes
    ? t
      ? t('duration.two_units', {
          first,
          second: t(minutes === 1 ? 'duration.minute' : 'duration.minutes', { count: minutes }),
        })
      : `${first} ${minutes} ${minutes === 1 ? 'minute' : 'minutes'}`
    : first
}

export function formatWorkingElapsed(seconds: number, t?: Translator) {
  if (seconds < 60) return t ? t('duration.seconds_short', { count: seconds }) : `${seconds}s`
  if (seconds < 3_600) {
    const minutes = Math.floor(seconds / 60)
    const remaining = seconds % 60
    const first = t ? t('duration.minutes_short', { count: minutes }) : `${minutes}m`
    return remaining
      ? t
        ? t('duration.two_units', { first, second: t('duration.seconds_short', { count: remaining }) })
        : `${minutes}m ${remaining}s`
      : first
  }
  const hours = Math.floor(seconds / 3_600)
  const minutes = Math.floor((seconds % 3_600) / 60)
  const first = t ? t('duration.hours_short', { count: hours }) : `${hours}h`
  return minutes
    ? t
      ? t('duration.two_units', { first, second: t('duration.minutes_short', { count: minutes }) })
      : `${hours}h ${minutes}m`
    : first
}

export function formatMessageTime(
  timestamp: number,
  now = new Date(),
  locale?: Intl.LocalesArgument,
) {
  const date = new Date(timestamp * 1_000)
  if (Number.isNaN(date.getTime())) return ''

  const time = new Intl.DateTimeFormat(locale, {
    hour: 'numeric',
    minute: '2-digit',
  }).format(date)
  const dateOnly = localDateNumber(date)
  const today = localDateNumber(now)
  if (dateOnly >= today) return time

  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1)
  if (sameLocalDate(date, yesterday)) {
    // Hermes (React Native) ships Intl.DateTimeFormat but not
    // Intl.RelativeTimeFormat; fall back to the English label there.
    const label = typeof Intl.RelativeTimeFormat === 'function'
      ? new Intl.RelativeTimeFormat(locale, { numeric: 'auto' }).format(-1, 'day')
      : 'yesterday'
    return `${capitalize(label)} ${time}`
  }

  const weekStart = new Date(now.getFullYear(), now.getMonth(), now.getDate())
  weekStart.setDate(weekStart.getDate() - ((weekStart.getDay() + 6) % 7))
  if (dateOnly >= localDateNumber(weekStart)) {
    const weekday = new Intl.DateTimeFormat(locale, { weekday: 'long' }).format(date)
    return `${weekday} ${time}`
  }

  if (language(locale) === 'en') {
    const month = new Intl.DateTimeFormat(locale, { month: 'short' }).format(date)
    const day = date.getDate()
    const year = date.getFullYear() === now.getFullYear() ? '' : ` ${date.getFullYear()}`
    return `${month} ${day}${ordinalSuffix(day)}${year}, ${time}`
  }
  const calendar = new Intl.DateTimeFormat(locale, {
    month: 'short',
    day: 'numeric',
    ...(date.getFullYear() === now.getFullYear() ? {} : { year: 'numeric' }),
  }).format(date)
  return `${calendar} ${time}`
}

export function fencedCode(content: string): string | null {
  const codeBlocks: string[] = []
  const segments = content.split('```')
  for (let index = 1; index < segments.length; index += 2) {
    const fenced = segments[index] ?? ''
    const newline = fenced.indexOf('\n')
    const code = newline === -1 ? fenced : fenced.slice(newline + 1)
    const normalized = code.trimEnd()
    if (normalized.trim()) codeBlocks.push(normalized)
  }
  return codeBlocks.length ? codeBlocks.join('\n\n') : null
}

export function activityTextRows(content: string): string[] {
  const rows: string[] = []
  for (const line of content.split(/\r?\n/)) {
    if (line.length <= 2_000) {
      rows.push(line)
      continue
    }
    for (let start = 0; start < line.length; start += 2_000) {
      rows.push(line.slice(start, start + 2_000))
    }
  }
  return rows
}

export function shouldVirtualizeActivityText(content: string, rows: readonly string[]) {
  return rows.length > 200 || content.length > 40_000
}

/**
 * Where the trailing run of answer text begins.
 *
 * With folding on, everything before this index hides. Activity at or after
 * it stays in place, matching a tool call that lands after the model has
 * already answered. Blank text is not an answer, so it does not extend the
 * run backward over the work between it and the final text.
 */
export function turnAnswerStart<T>(
  rows: readonly T[],
  isAnswerText: (row: T, index: number) => boolean,
): number {
  const lastText = lastIndexWhere(rows, isAnswerText)
  if (lastText < 0) return rows.length
  return lastIndexWhere(
    rows,
    (row, index) => index < lastText && !isAnswerText(row, index),
  ) + 1
}

export interface TurnFoldPlan {
  /** Index of the first hidden row, where the disclosure is inserted. */
  anchorIndex: number
  /** Indexes hidden while the disclosure is collapsed. */
  hiddenIndexes: number[]
}

/**
 * Fold plan for one settled turn. Everything before the trailing answer —
 * thoughts, commands, and interim text — hides behind one disclosure on the
 * first of those rows. Returns null when that prefix is empty, or when the
 * appearance setting leaves the work expanded.
 */
export function turnFoldPlan<T>(
  rows: readonly T[],
  isAnswerText: (row: T, index: number) => boolean,
  foldWork = true,
): TurnFoldPlan | null {
  if (!foldWork || rows.length === 0) return null
  const answerStart = turnAnswerStart(rows, isAnswerText)
  if (answerStart === 0) return null
  return {
    anchorIndex: 0,
    hiddenIndexes: Array.from({ length: answerStart }, (_, index) => index),
  }
}

/**
 * The desktop attaches one footer to the terminal assistant part of each
 * settled turn. With folding on, the copy is the trailing answer the fold
 * leaves visible. With folding off, every non-empty assistant part is on
 * screen, so the copy joins them. The time is the turn completion time.
 */
export function assistantResponseFooters(session: AgentSession, foldWork = true) {
  const footers = new Map<number, AssistantResponseFooter>()
  const turns = new Map(session.turns.map((turn) => [turn.id, turn]))
  const rowsByTurn = new Map<string, Array<number | null>>()
  const blocksByAnchor = new Map<number, AgentSession['transcript_blocks']>()

  for (const block of session.transcript_blocks) {
    if (!block.turn_id) continue
    const anchor = Math.min(block.after_message, session.messages.length)
    const blocks = blocksByAnchor.get(anchor) ?? []
    blocks.push(block)
    blocksByAnchor.set(anchor, blocks)
  }
  for (let index = 0; index <= session.messages.length; index++) {
    for (const block of blocksByAnchor.get(index) ?? []) {
      const rows = rowsByTurn.get(block.turn_id!) ?? []
      rows.push(null)
      rowsByTurn.set(block.turn_id!, rows)
    }
    const message = session.messages[index]
    if (message?.role === 'assistant' && message.turn_id) {
      const rows = rowsByTurn.get(message.turn_id) ?? []
      rows.push(index)
      rowsByTurn.set(message.turn_id, rows)
    }
  }

  for (const [turnId, rows] of rowsByTurn) {
    const turn = turns.get(turnId)
    if (turn?.status === 'running') continue
    const messageIndexes = rows.filter((index): index is number => index !== null)
    const footerIndex = messageIndexes.at(-1)
    if (footerIndex === undefined || session.messages[footerIndex]!.streaming) continue
    const isAnswer = (index: number | null) =>
      index !== null && Boolean(session.messages[index]!.content.trim())
    const visible = foldWork ? rows.slice(turnAnswerStart(rows, isAnswer)) : rows
    const content = visible
      .flatMap((index) => index === null ? [] : [session.messages[index]!])
      .filter((message) => message.content.trim())
      .map((message) => message.content)
      .join('\n\n')
    footers.set(footerIndex, {
      content,
      timestamp: turn?.completed_at ?? session.messages[footerIndex]!.created_at,
    })
  }

  session.messages.forEach((message, index) => {
    if (message.role === 'assistant' && !message.turn_id && !message.streaming) {
      footers.set(index, { content: message.content, timestamp: message.created_at })
    }
  })
  return footers
}

function localDateNumber(date: Date) {
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate())
}

function sameLocalDate(left: Date, right: Date) {
  return left.getFullYear() === right.getFullYear()
    && left.getMonth() === right.getMonth()
    && left.getDate() === right.getDate()
}

function capitalize(value: string) {
  return value ? value[0]!.toLocaleUpperCase() + value.slice(1) : value
}

function language(locale?: Intl.LocalesArgument) {
  const resolved = new Intl.DateTimeFormat(locale).resolvedOptions().locale
  // Hermes (React Native) has no Intl.Locale; the BCP-47 primary language
  // subtag is everything before the first "-", which is all we compare on.
  if (typeof Intl.Locale === 'function') return new Intl.Locale(resolved).language
  return resolved.split('-')[0]!.toLowerCase()
}

function ordinalSuffix(day: number) {
  if (day % 100 >= 11 && day % 100 <= 13) return 'th'
  if (day % 10 === 1) return 'st'
  if (day % 10 === 2) return 'nd'
  if (day % 10 === 3) return 'rd'
  return 'th'
}

function lastIndexWhere<T>(values: readonly T[], predicate: (value: T, index: number) => boolean) {
  for (let index = values.length - 1; index >= 0; index--) {
    if (predicate(values[index]!, index)) return index
  }
  return -1
}

function activityNoun(kind: ActivityItem['kind'], count: number) {
  const nouns: Record<ActivityItem['kind'], [string, string]> = {
    reasoning: ['thought', 'thoughts'],
    command: ['command', 'commands'],
    fileChange: ['file edit', 'file edits'],
    fileRead: ['file read', 'file reads'],
    fileSearch: ['file search', 'file searches'],
    fileList: ['file list', 'file lists'],
    search: ['search', 'searches'],
    plan: ['plan step', 'plan steps'],
    tool: ['tool call', 'tool calls'],
  }
  const [one, many] = nouns[kind]
  return count === 1 ? one : many
}

function activityNounKey(kind: ActivityItem['kind'], count: number) {
  const keys: Record<ActivityItem['kind'], [string, string]> = {
    reasoning: ['activity.thought', 'activity.thoughts'],
    command: ['activity.command', 'activity.commands'],
    fileChange: ['activity.file_edit', 'activity.file_edits'],
    fileRead: ['activity.file_read', 'activity.file_reads'],
    fileSearch: ['activity.file_search', 'activity.file_searches'],
    fileList: ['activity.file_list', 'activity.file_lists'],
    search: ['activity.search', 'activity.searches'],
    plan: ['activity.plan_step', 'activity.plan_steps'],
    tool: ['activity.tool_call', 'activity.tool_calls'],
  }
  const [one, many] = keys[kind]
  return count === 1 ? one : many
}

function pathName(path: string) {
  return path.split(/[\\/]/).filter(Boolean).at(-1) ?? path
}

function toolNameLeaf(name: string) {
  const namespaceLeaf = name.trim().split('__').at(-1) ?? name.trim()
  return namespaceLeaf.split(/[:./]/).at(-1) ?? namespaceLeaf
}

function isAskUserQuestion(activity: ActivityItem) {
  if (activity.kind !== 'tool') return false
  const compact = toolNameLeaf(activity.title).replace(/[\s_-]+/g, '').toLocaleLowerCase()
  return compact === 'askuserquestion' || compact === 'askquestion'
}

function humanizeToolName(name: string) {
  const trimmed = name.trim()
  if (/\s/.test(trimmed)) return trimmed
  const display = toolNameLeaf(trimmed)
    .replace(/[_-]+/g, ' ')
    .replace(/([a-z\d])([A-Z])/g, '$1 $2')
    .replace(/([A-Z])([A-Z][a-z])/g, '$1 $2')
    .trim()
  return display ? display[0]!.toLocaleUpperCase() + display.slice(1) : 'Tool'
}

function activityToolDisplayName(activity: ActivityItem, t?: Translator) {
  if (isAskUserQuestion(activity)) {
    return t ? t('activity.ask_questions') : 'Ask questions'
  }
  const target = activity.display_target?.trim()
  if (target) return target
  if (!isGenericActivityTitle(activity)) return humanizeToolName(activity.title)
  return t ? t('activity.tool') : 'Tool'
}

function isGenericActivityTitle(activity: ActivityItem) {
  const normalized = activity.title.trim().toLocaleLowerCase().replace(/[\s_-]+/g, '')
  const generic = {
    command: ['command', 'runcommand', 'shell', 'shellcommand', 'execute', 'exec'],
    fileChange: ['filechange', 'editfile', 'writefile', 'patch', 'applypatch'],
    fileRead: ['fileread', 'readfile', 'read'],
    fileSearch: ['filesearch', 'searchfiles', 'findfiles', 'grep'],
    fileList: ['filelist', 'listfiles', 'listdirectory', 'ls'],
    search: ['search', 'websearch'],
    plan: ['plan', 'planupdated', 'updateplan'],
    tool: ['tool'],
    reasoning: ['reasoning'],
  }[activity.kind]
  return generic.includes(normalized)
}
