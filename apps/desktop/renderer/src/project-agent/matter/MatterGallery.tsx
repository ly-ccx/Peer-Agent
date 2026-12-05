import { useState } from 'react';
import { ImageLightbox } from '../../chat/components/thread/ImageLightbox';
import type { MatterShot } from './matterPictures';

export function MatterGallery({ shots, zh }: { shots: readonly MatterShot[]; zh: boolean }) {
  const [selected, select] = useState<string | null>(null);
  const index = shots.findIndex(shot => shot.id === selected);
  const shot = shots[index];
  if (!shots.length) return null;
  return <section className="matter-object-section">
    <h3>{zh ? `验收实拍 · ${shots.length} 张` : `Image evidence · ${shots.length}`}</h3>
    <div className="matter-gallery">{shots.slice(0, 4).map((item, i) =>
      <button type="button" key={item.id} onClick={() => select(item.id)} aria-label={item.name}>
        <img src={item.dataUrl} alt="" />
        {i === 3 && shots.length > 4
          ? <span className="matter-shot-more">{zh ? `+${shots.length - 4} 张实拍` : `+${shots.length - 4} more`}<small>{zh ? '查看全部实拍' : 'View all photos'}</small></span>
          : <span className="matter-shot-caption">{item.name}</span>}
      </button>)}</div>
    {shot && <ImageLightbox source={{ name: shot.name, path: shot.name, dataUrl: shot.dataUrl, load: shot.load, displayNameOnly: true }}
      isZh={zh} onClose={() => select(null)} navigation={{ index, total: shots.length, go: i => select(shots[i].id) }} />}
  </section>;
}
