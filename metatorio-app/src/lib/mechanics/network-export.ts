// 显式使用原始尺寸，避免 Cytoscape 隐式乘以设备像素比；渲染按小块分区而非整图大画布。
export function networkPngSize(width: number, height: number) {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    throw new Error('网络图像边界无效，请先重排布局');
  }
  return {width: Math.ceil(width), height: Math.ceil(height)};
}

export interface NetworkTile {x:number;y:number;width:number;height:number}
/** 枚举与区域相交的完整分区，始终从图片原点对齐。 */
export function* networkPngTiles(
  width:number,height:number,tileWidth:number,tileHeight:number,
  region:NetworkTile = {x:0,y:0,width,height}
):Generator<NetworkTile>{
  const right=region.x+region.width,bottom=region.y+region.height;
  if(![width,height,tileWidth,tileHeight,region.width,region.height].every(n=>Number.isSafeInteger(n)&&n>0)
    || ![region.x,region.y].every(n=>Number.isSafeInteger(n)&&n>=0)
    || right>width || bottom>height) throw new Error('PNG 分区尺寸无效');
  for(let y=region.y-region.y%tileHeight;y<bottom;y+=tileHeight) {
    for(let x=region.x-region.x%tileWidth;x<right;x+=tileWidth) {
      yield {x,y,width:Math.min(tileWidth,width-x),height:Math.min(tileHeight,height-y)};
    }
  }
}

// Canvas 对斜线的抗锯齿受裁剪范围影响。绘制网格由图片尺寸固定，
// 任意传输分区都从同一网格取像素。与当前宿主的 2048×512、32 MiB 条带
// 对齐只为了复用画布和减少读回。极宽图片每次至少绘制一行。
export function networkPngRasterPages(width:number,height:number,region:NetworkTile) {
  const rows = Math.min(512, Math.max(1, Math.floor((32 * 1024 * 1024) / (4 * width))));
  return networkPngTiles(width,height,2048,rows,region);
}
