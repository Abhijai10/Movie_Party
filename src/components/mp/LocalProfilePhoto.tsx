import { useState, useRef, useEffect } from "react";

const KEY = "movie-party.local-profile-photo";
const LIMIT = 2 * 1024 * 1024;
const ERROR = "Choose a PNG or JPEG under 2 MB, at most 2048 × 2048.";

export function photoDimensions(bytes: ArrayBuffer): [number, number] {
  if (bytes.byteLength > LIMIT || bytes.byteLength < 24) throw Error(ERROR);
  const d = new DataView(bytes);
  let size: [number, number] | null = null;
  if (d.getUint32(0) === 0x89504e47 && d.getUint32(4) === 0x0d0a1a0a &&
      d.getUint32(8) === 13 && d.getUint32(12) === 0x49484452) {
    size = [d.getUint32(16), d.getUint32(20)];
  } else if (d.getUint16(0) === 0xffd8) {
    for (let i = 2; i + 4 <= d.byteLength;) {
      if (d.getUint8(i++) !== 0xff) break;
      while (i < d.byteLength && d.getUint8(i) === 0xff) i++;
      if (i + 3 > d.byteLength) break;
      const marker = d.getUint8(i++), n = d.getUint16(i);
      if (n < 2 || i + n > d.byteLength || marker === 0xda || marker === 0xd9) break;
      if ((marker === 0xc0 || marker === 0xc1 || marker === 0xc2) && n >= 8) {
        size = [d.getUint16(i + 5), d.getUint16(i + 3)]; break;
      }
      i += n;
    }
  }
  if (!size || size.some(n => n < 1 || n > 2048)) throw Error(ERROR);
  return size;
}

export function storedPhoto() {
  try {
    const value = localStorage.getItem(KEY);
    if (!value || value.length > 32000 || !value.startsWith("data:image/jpeg;base64,")) return "";
    const data=Uint8Array.from(atob(value.slice(23)), c=>c.charCodeAt(0));
    return photoDimensions(data.buffer).every(n=>n===128) ? value : "";
  } catch { return ""; }
}

async function localPhoto(file: File) {
  if (file.size > LIMIT) throw Error(ERROR);
  const bytes = await file.arrayBuffer();
  const [width, height] = photoDimensions(bytes);
  const bitmap = await createImageBitmap(new Blob([bytes]));
  try {
    if (Math.max(bitmap.width, bitmap.height) > 2048 ||
        !((bitmap.width === width && bitmap.height === height) || (bitmap.width === height && bitmap.height === width))) throw Error(ERROR);
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 128;
    const context = canvas.getContext("2d");
    if (!context) throw Error(ERROR);
    const side = Math.min(bitmap.width, bitmap.height);
    context.fillRect(0, 0, 128, 128);
    context.drawImage(bitmap, (bitmap.width-side)/2, (bitmap.height-side)/2, side, side, 0,0,128,128);
    const data = canvas.toDataURL("image/jpeg", .78);
    if (!data.startsWith("data:image/jpeg;base64,") || data.length > 32000) throw Error(ERROR);
    return data;
  } finally { bitmap.close(); }
}

export function localPhotoImage(photo:string, preview=false) {
  return <img data-testid={preview ? "local-profile-photo-preview" : "local-profile-photo-roster"} src={photo} alt={preview ? "Local profile photo" : ""} style={{width:"100%",height:"100%",borderRadius:"50%",objectFit:"cover"}} />;
}

/** User-selected, local-only photo. No path, original bytes or peer payload. */
export function LocalProfilePhoto({ name }: { name: string }) {
  const [photo, setPhoto] = useState(storedPhoto);
  const [error, setError] = useState("");
  const version = useRef(0);
  useEffect(() => () => { version.current++; }, []);
  async function pick(file: File) {
    const id = ++version.current;
    try {
      const value = await localPhoto(file);
      if (id !== version.current) return;
      localStorage.setItem(KEY, value); setPhoto(value); setError("");
    } catch (reason) { if (id === version.current) setError(reason instanceof Error && reason.message === ERROR ? ERROR : "Could not save that local photo."); }
  }
  return <div className="flex flex-wrap items-center justify-end gap-2">
    <span className="camera-avatar" style={{width:48,height:48}}>
      {photo ? localPhotoImage(photo,true) : name.trim().slice(0,2).toUpperCase() || "?"}
    </span>
    <label className="settings-name-save">Choose
      <input type="file" accept="image/png,image/jpeg" aria-label="Choose local profile photo" data-testid="local-profile-photo-input" className="sr-only" onChange={e=>{const f=e.currentTarget.files?.[0];e.currentTarget.value="";if(f)void pick(f);}} />
    </label>
    {photo && <button type="button" data-testid="local-profile-photo-remove" className="settings-name-save" onClick={()=>{version.current++;try{localStorage.removeItem(KEY);setPhoto("");setError("");}catch{setError("Could not remove the local photo.");}}}>Remove</button>}
    {error && <p role="alert" className="w-full text-sm">{error}</p>}
  </div>;
}
