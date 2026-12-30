import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { instantOf, localOf } from './window';

/** The control of a day (`YYYY-MM-DD`), or of an `instant`, which is shown and typed as the reader's clock has it
 * and goes out in UTC. What it was given stays as it is until the reader changes it: an instant can be finer
 * than what is shown of it. Half of one keeps the form from being sent, as the browser has it. */
export function TimeInput({
  id,
  value,
  onChange,
  instant,
  required,
  invalid,
  describedBy,
}: {
  id: string;
  value: string;
  onChange: (value: string) => void;
  instant: boolean;
  required: boolean;
  invalid: boolean;
  describedBy?: string | undefined;
}) {
  const { t } = useTranslation();
  const local = localOf(value);
  // Seconds are only asked for once there are some; from then on they stay, or they would go while they are typed.
  const [fine, setFine] = useState(false);
  if (!fine && instant && local.length > 'YYYY-MM-DDTHH:mm'.length) setFine(true);
  const common = { id, required, 'aria-invalid': invalid };
  if (!instant) {
    return (
      <input
        {...common}
        type="date"
        max="9999-12-31"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        aria-describedby={describedBy}
      />
    );
  }
  const zone = `${id}-zone`;
  return (
    <>
      <input
        {...common}
        type="datetime-local"
        max="9999-12-31T23:59:59"
        step={fine ? 1 : 60}
        value={local}
        onChange={(event) => onChange(instantOf(event.target.value))}
        aria-describedby={describedBy === undefined ? zone : `${zone} ${describedBy}`}
      />
      <p id={zone} className="hint">
        {t('kit.timeZone', { zone: new Intl.DateTimeFormat().resolvedOptions().timeZone })}
      </p>
    </>
  );
}
