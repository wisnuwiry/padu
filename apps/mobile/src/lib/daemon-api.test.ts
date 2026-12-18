import { describe, expect, test } from 'bun:test';
import type { PaduClient } from '@padu/client';

import {
  browseDaemonDirectory,
  createProject,
  markSessionSeen,
  persistProject,
  renameDaemonSession,
  setSessionArchived,
  setSessionPinned,
} from './daemon-api';

describe('mobile daemon API', () => {
  test('browses a directory on the remote host', async () => {
    let command: unknown;
    const directory = {
      type: 'directory' as const,
      path: '/Users/me',
      parent: '/Users',
      home: '/Users/me',
      filesystem_root: '/',
      entries: [],
    };
    const client = {
      request: async (next: unknown) => {
        command = next;
        return { type: 'workspace', result: directory };
      },
    } as unknown as PaduClient;

    await expect(browseDaemonDirectory(client, null)).resolves.toEqual(directory);
    expect(command).toEqual({
      type: 'workspace',
      operation: { type: 'browseDirectory', path: null },
    });
  });

  test('normalizes absolute Unix and Windows project paths', () => {
    expect(createProject('/srv/padu/', 'one', 10)).toEqual({
      id: 'one',
      name: 'padu',
      path: '/srv/padu',
      created_at: 10,
    });
    expect(createProject('C:\\dev\\padu\\', 'two', 10).name).toBe('padu');
    expect(() => createProject('dev/padu', 'three')).toThrow('absolute path');
  });

  test('persists a project without replacing sessions', async () => {
    const commands: unknown[] = [];
    const client = {
      request: async (command: any) => {
        commands.push(command);
        if (command.type === 'loadTaskState') {
          return {
            type: 'taskState',
            revision: 2,
            projects: [],
            sessions: [{ id: 'live' }],
          };
        }
        return { type: 'taskStateSaved', revision: 3, sessions: [] };
      },
    } as unknown as PaduClient;
    const project = createProject('/srv/padu', 'project', 10);

    const saved = await persistProject(client, project);
    expect(saved.project).toEqual(project);
    expect(commands[1]).toEqual({
      type: 'saveTaskState',
      projects: [project],
      liveSessionIds: ['live'],
      sessions: [],
    });
  });

  test('routes pin, archive, and rename metadata edits through daemon commands', async () => {
    const commands: Array<{ command: unknown; sessionId?: string }> = [];
    const client = {
      request: async (command: unknown, sessionId?: string) => {
        commands.push({ command, sessionId });
        return { type: 'sessionMetadataUpdated', session: { id: sessionId, title: 'Renamed' } };
      },
    } as unknown as PaduClient;

    await setSessionPinned(client, 'session-1', true);
    await setSessionArchived(client, 'session-1', false);
    await renameDaemonSession(client, 'session-1', 'Renamed');
    await markSessionSeen(client, 'session-1');

    expect(commands).toEqual([
      { command: { type: 'setSessionPinned', pinned: true }, sessionId: 'session-1' },
      { command: { type: 'setSessionArchived', archived: false }, sessionId: 'session-1' },
      { command: { type: 'renameSession', title: 'Renamed' }, sessionId: 'session-1' },
      { command: { type: 'markSessionSeen' }, sessionId: 'session-1' },
    ]);
  });
});
