import path from 'node:path';
import os from 'node:os';
import { stat } from 'node:fs/promises';

// Resolve only Chrome's standard user-data location. Core validates the endpoint and owns the connection.
export async function defaultChromeEndpoint() {
  const home = os.homedir();
  const directory = process.platform === 'darwin' ? path.join(home, 'Library/Application Support/Google/Chrome')
    : process.platform === 'win32' ? path.join(process.env.LOCALAPPDATA || path.join(home, 'AppData/Local'), 'Google/Chrome/User Data')
    : path.join(process.env.XDG_CONFIG_HOME || path.join(home, '.config'), 'google-chrome');
  const file = path.join(directory, 'DevToolsActivePort');
  return (await stat(file).catch(() => null))?.isFile() ? file : null;
}
