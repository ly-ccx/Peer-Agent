import { useId, type ReactNode } from 'react';

/** A single paper group: its heading, description and controls share one boundary. */
export function SettingsGroup({ title, description, action, children, className = '' }: {
  readonly title: ReactNode;
  readonly description?: ReactNode;
  readonly action?: ReactNode;
  readonly children: ReactNode;
  readonly className?: string;
}) {
  const headingId = useId();
  return (
    <section className={`frost-settings-group ${className}`} aria-labelledby={headingId}>
      <header className="frost-group-heading">
        <div className="frost-group-heading-copy">
          <h2 id={headingId}>{title}</h2>
          {description ? <p>{description}</p> : null}
        </div>
        {action ? <div className="frost-group-heading-action">{action}</div> : null}
      </header>
      <div className="frost-group-content">{children}</div>
    </section>
  );
}
