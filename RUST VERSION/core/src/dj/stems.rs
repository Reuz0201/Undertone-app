//! Explicit user-selected local stems. No extraction, network or separation.
use crate::audio::{deck::Deck,source::TrackSource,Flow};
use std::{path::{Path,PathBuf},time::SystemTime};
const MAX_FILE:u64=512*1024*1024;
const MAX_DURATION:f64=600.0;
type Result<T>=std::result::Result<T,&'static str>;
#[derive(Clone,Debug)]
struct FileStamp{path:PathBuf,len:u64,modified:SystemTime}
impl FileStamp{
 fn get(path:&Path)->Result<Self>{
    if !path.is_absolute(){return Err("Выберите локальный аудиофайл");}
    #[cfg(windows)] {
       use std::path::{Component,Prefix};
       if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_))){return Err("Выберите файл на локальном диске");}
    }
    let path=std::fs::canonicalize(path).map_err(|_|"Аудиофайл недоступен")?;
    let m=std::fs::metadata(&path).map_err(|_|"Аудиофайл недоступен")?;
    if !m.is_file()||m.len()==0||m.len()>MAX_FILE{return Err("Файл слишком большой или недоступен");}
    Ok(Self{path,len:m.len(),modified:m.modified().map_err(|_|"Аудиофайл недоступен")?})
 }
 fn unchanged(&self)->bool{Self::get(&self.path).is_ok_and(|s|s.path==self.path&&s.len==self.len&&s.modified==self.modified)}
 fn open(&self)->Result<TrackSource>{if !self.unchanged(){return Err("Аудиофайлы изменились; подключите дорожки заново");}TrackSource::file(&self.path,0.0).map_err(|_|"Не удалось декодировать аудио")}
}
#[derive(Clone,Debug)]
pub struct StemBinding{master:FileStamp,instrumental:FileStamp,vocals:FileStamp}
pub struct StemSources{pub instrumental:TrackSource,pub vocals:TrackSource}
impl StemBinding{
 pub fn validate(master:&Path,instrumental:&Path,vocals:&Path)->Result<Self>{
    let s=Self{master:FileStamp::get(master)?,instrumental:FileStamp::get(instrumental)?,vocals:FileStamp::get(vocals)?};
    if s.master.path==s.instrumental.path||s.master.path==s.vocals.path||s.instrumental.path==s.vocals.path{return Err("Оригинал, инструментал и вокал должны быть разными файлами");}
    for path in [&s.instrumental.path,&s.vocals.path]{
        if !path.extension().and_then(|e|e.to_str()).is_some_and(|s|s.eq_ignore_ascii_case("wav")||s.eq_ignore_ascii_case("flac")){return Err("Дорожки должны быть WAV или FLAC");}
    }
    let m=s.master.open()?;let i=s.instrumental.open()?;let v=s.vocals.open()?;
    let rate=m.rate;
    if !(8000..=96000).contains(&rate)||i.rate!=rate||v.rate!=rate{return Err("Частоты дискретизации дорожек и оригинала должны совпадать");}
    if !(4.0..=MAX_DURATION).contains(&m.duration)||[i.duration,v.duration].iter().any(|d|!d.is_finite()||(d-m.duration).abs()>0.05){return Err("Длительность дорожек должна совпадать с оригиналом");}
    let mut m=Deck::new(m,"master".into(),1.0,rate);
    let mut i=Deck::new(i,"instrumental".into(),1.0,rate);
    let mut v=Deck::new(v,"vocals".into(),1.0,rate);
    let (mut ma,mut ia,mut va)=(vec![0.0;8192],vec![0.0;8192],vec![0.0;8192]);
    let (mut ref_energy,mut error,mut ie,mut ve)=(0.0f64,0.0f64,0.0f64,0.0f64);
    let mut frames=0usize;
    loop{
        let (mn,mf)=m.render(&mut ma).map_err(|_|"Не удалось декодировать оригинал")?;
        let (in_,if_)=i.render(&mut ia).map_err(|_|"Не удалось декодировать инструментал")?;
        let (vn,vf)=v.render(&mut va).map_err(|_|"Не удалось декодировать вокал")?;
        if mn!=in_||mn!=vn||[mf,if_,vf].contains(&Flow::Starved){return Err("Число аудиосэмплов дорожек не совпадает");}
        frames+=mn;if frames as f64/rate as f64>MAX_DURATION+1.0{return Err("Трек длиннее 10 минут");}
        let (mut local_ref,mut local_error)=(0.0f64,0.0f64);
        for ((m,i),v) in ma[..mn*2].iter().zip(&ia).zip(&va){
            let (m,i,v)=(*m as f64,*i as f64,*v as f64);
            if !m.is_finite()||!i.is_finite()||!v.is_finite(){return Err("Некорректные аудиосэмплы");}
            ref_energy+=m*m;error+=(m-i-v).powi(2);local_ref+=m*m;local_error+=(m-i-v).powi(2);ie+=i*i;ve+=v*v;
        }
        if local_error/local_ref.max(mn as f64*1e-7)>0.04{return Err("Сумма дорожек отличается от оригинала на части трека");}
        if mn==0||[mf,if_,vf].contains(&Flow::End){
            if mf!=Flow::End||if_!=Flow::End||vf!=Flow::End{return Err("Число аудиосэмплов дорожек не совпадает");}break;
        }
    }
    if ref_energy<1e-6||ie<ref_energy*0.0001||ve<ref_energy*0.0001||error/ref_energy>0.0064{return Err("Дорожки не совпадают с оригиналом по звучанию или синхронизации");}
    if !s.master.unchanged()||!s.instrumental.unchanged()||!s.vocals.unchanged(){return Err("Файлы изменились во время проверки");}
    Ok(s)
 }
 pub fn open_for(&self,master:&Path)->Result<StemSources>{
    let stamp=FileStamp::get(master)?;
    if stamp.path!=self.master.path||!self.master.unchanged(){return Err("Оригинал изменился; подключите дорожки заново");}
    let instrumental=self.instrumental.open()?;let vocals=self.vocals.open()?;
    Ok(StemSources{instrumental,vocals})
 }
}

#[cfg(test)]
pub(crate) mod tests{
 use super::*;
 use std::{fs,io::Write};
 pub(crate) struct Fixture(pub PathBuf);
 impl Drop for Fixture{
   fn drop(&mut self){for name in ["master.wav","instrumental.wav","vocals.wav","bad.wav","quiet.wav","wrongrate.wav"]{let _=fs::remove_file(self.0.join(name));}let _=fs::remove_dir(&self.0);}
 }
 fn write_wav(path:&Path,rate:u32,kind:u8){
    let mut f=fs::File::create_new(path).unwrap();let frames=rate*10;let bytes=frames*4;
    f.write_all(b"RIFF").unwrap();f.write_all(&(36+bytes).to_le_bytes()).unwrap();f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();f.write_all(&1u16.to_le_bytes()).unwrap();f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&rate.to_le_bytes()).unwrap();f.write_all(&(rate*4).to_le_bytes()).unwrap();f.write_all(&4u16.to_le_bytes()).unwrap();f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();f.write_all(&bytes.to_le_bytes()).unwrap();
    let mut data=Vec::with_capacity(bytes as usize);
    for k in 0..frames{
        let t=k as f64/rate as f64;
        let i=(7000.0*(std::f64::consts::TAU*111.0*t).sin()) as i16;
        let v=(6000.0*(std::f64::consts::TAU*791.0*t).sin()) as i16;
        let bad=(6000.0*(std::f64::consts::TAU*791.0*t+0.8).sin()) as i16;
        let pair=match kind{0=>[i,v],1=>[i,0],2=>[0,v],3=>[0,bad],_=>[0,0]};
        for x in pair{data.extend_from_slice(&x.to_le_bytes());}
    }
    f.write_all(&data).unwrap();
 }
 pub(crate) fn fixture()->Fixture{
    let f=Fixture(std::env::temp_dir().join(format!("undertone-stems-test-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())));
    fs::create_dir(&f.0).unwrap();
    for (name,k) in [("master.wav",0),("instrumental.wav",1),("vocals.wav",2),("bad.wav",3),("quiet.wav",4)]{write_wav(&f.0.join(name),48000,k);}
    write_wav(&f.0.join("wrongrate.wav"),44100,2);f
 }
 #[test]
 fn explicit_stems_validate_and_reject_bad_alignment(){
    let f=fixture();let master=f.0.join("master.wav");let instrumental=f.0.join("instrumental.wav");let vocals=f.0.join("vocals.wav");
    let binding=StemBinding::validate(&master,&instrumental,&vocals).unwrap();
    assert!(binding.open_for(&master).is_ok());
    assert!(StemBinding::validate(&master,&instrumental,&f.0.join("bad.wav")).is_err());
    assert!(StemBinding::validate(&master,&instrumental,&f.0.join("wrongrate.wav")).is_err());
    assert!(binding.open_for(&f.0.join("quiet.wav")).is_err());
    use std::io::Write as _;
    fs::OpenOptions::new().append(true).open(&vocals).unwrap().write_all(&[0]).unwrap();
    assert!(binding.open_for(&master).is_err());
 }
}
