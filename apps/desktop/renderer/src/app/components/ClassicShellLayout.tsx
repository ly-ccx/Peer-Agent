import type { ReactNode } from 'react';
import '../../styles/classic-shell.css';

export default function ClassicShellLayout({ children }: { children: ReactNode }) {
  return <div className="app-layout classic-shell-root">{children}</div>;
}
