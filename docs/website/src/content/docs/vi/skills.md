---
title: "Garcon Skills"
description: "Cài bộ kỹ năng đi kèm và chọn quy trình cho phối hợp, tin nhắn, ủy quyền, lịch chạy, ticket và đánh giá chuyên sâu."
---

Garcon Skills là gói đi kèm tùy chọn dạy các tác nhân tương thích dùng các giao diện điều khiển hiển thị của Garcon. Nó tách biệt với ứng dụng Garcon và không tạo quyền worker mới.

## Cài đặt {#install}

Trên tài khoản/máy tính nơi tác nhân tải kỹ năng của nó:

```sh
git clone https://github.com/cfal/garcon-skills.git
cd garcon-skills
./link.sh
```

Trình cài liên kết các kỹ năng vào `~/.claude/skills`, `~/.codex/skills`, `~/.agents/skills` và `~/.pi/agent/skills`. Nó thay thế các mục hiện có cùng tên, kể cả mục không phải liên kết mềm. Hãy sao lưu các tùy chỉnh cục bộ trước. Giữ bản checkout còn nguyên vẹn vì các mục đã cài là liên kết.

Chạy `./unlink.sh` từ bản checkout để chỉ xóa các liên kết mềm trỏ ngược về checkout đó. Cài trên bộ điều khiển không cài kỹ năng trên các trình thực thi từ xa; hãy lặp lại bước thiết lập ở nơi tác nhân thực sự chạy.

Garcon kèm theo các script cho Captain, các chuyên gia Amp, tác nhân độc lập, tác vụ được ủy quyền, tin nhắn, lịch chạy, ticket, nhóm được quản lý và quy trình. Với công việc bên trong một cuộc trò chuyện Garcon, nên chọn [prompt hoặc script](/vi/prompts-and-scripts/) tương ứng; nó không cần cài gói kỹ năng đi kèm. Dùng gói này cho các quy trình dựa trên CLI và cho các kỹ năng mà Garcon chưa cung cấp dưới dạng prompt và script.

## Chọn một quy trình {#choose-a-workflow}

| Kỹ năng | Mục đích |
| --- | --- |
| `garcon-captain` | Tìm, kiểm tra, tổ chức và phối hợp các cuộc trò chuyện hiển thị |
| `garcon-agent` | Bắt đầu hoặc tiếp tục một tác nhân Pi, Claude, Codex hoặc OpenCode đã chọn qua CLI |
| `garcon-task` | Quản lý các cuộc trò chuyện con được ủy quyền trực tiếp bằng lệnh trong cuộc trò chuyện |
| `garcon-message` | Gửi tin nhắn đến các cuộc trò chuyện hiện có, kèm nguồn gốc hiển thị trừ khi chủ động ẩn danh |
| `garcon-schedule` | Đặt lịch prompt tương lai hoặc lặp lại trong cuộc trò chuyện hiện tại |
| `garcon-ticket` | Đọc, tạo, nhận phụ trách, cập nhật và đóng ticket lâu dài |
| `garcon-amp` | Trang bị cho cuộc trò chuyện mẹ các chuyên gia Oracle, Finder, Librarian và Reporter mới |

Hãy yêu cầu một quy trình có giới hạn rõ ràng: “Dùng Garcon để nhờ một đánh giá độc lập về diff này” hữu ích hơn một chỉ dẫn mơ hồ bảo mở thêm trợ lý. Hãy nêu thư mục, kết quả mong muốn, ràng buộc chỉnh sửa và kỳ vọng kiểm chứng.

## Yêu cầu và thẩm quyền {#requirements-and-authority}

Kiểm tra [quy tắc Script và quyền CLI của trình thực thi](/vi/permissions/) cho những thao tác kỹ năng sử dụng. Trình khởi chạy CLI từ xa cần một tài khoản worker được ủy quyền và runtime tìm thấy được.

Các kỹ năng dùng giá trị chính xác từ danh mục hiện tại và trả về cuộc trò chuyện, tin nhắn hoặc kết quả hiển thị. Chúng không cấp chế độ bỏ qua kiểm tra quyền, không đồng bộ tệp và không bảo đảm công việc thành công. Hãy kiểm tra từng kết quả và diff thực tế.

## Kỹ năng so với prompt và script {#skills-versus-prompts-and-scripts}

[Prompt và script](/vi/prompts-and-scripts/) có thể cung cấp chỉ dẫn hoặc hàm Python cho một cuộc trò chuyện. Một kỹ năng còn có thể đòi hỏi tệp cục bộ hoặc trình khởi chạy trên trình thực thi.

Hãy đối chiếu kỹ năng đã cài với các [điều khiển lệnh tác nhân](/vi/agent-commands/) hiện tại trước khi dùng các ví dụ XML cũ.
