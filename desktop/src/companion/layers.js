// 在包内定位经构建时白名单和 SHA-256 核验的纹理。
export function layers(data) {
  const raw=atob(data), bytes=new Uint8Array(raw.length);
  for(let i=0;i<bytes.length;i++) bytes[i]=raw.charCodeAt(i);
  const payloadBase=8 + new DataView(bytes.buffer).getUint32(4,true);
  const model=JSON.parse(new TextDecoder().decode(bytes.subarray(8,payloadBase)));
  const texture=layer=>{
    const offset=payloadBase+layer.off;
    return createImageBitmap(new Blob([bytes.subarray(offset,offset+layer.len)],{type:layer.mime}));
  };
  return {bytes,model,texture};
}
