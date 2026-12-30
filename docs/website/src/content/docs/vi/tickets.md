---
title: "Ticket"
description: "Theo dõi công việc lâu dài với thuộc tính ticket, bình luận, phụ thuộc và lịch sử, rồi liên kết ticket với cuộc trò chuyện tác nhân."
---

Ticket là bản ghi công việc lâu dài trong không gian làm việc. Tạo chúng trước khi chọn tác nhân, giữ lịch sử của chúng sau khi xóa cuộc trò chuyện, và dùng chúng để điều phối công việc kéo dài hơn một cuộc trò chuyện.

## Tạo và tổ chức {#create-and-organize}

Mở **Ticket** từ menu thêm của một cửa sổ. Chuyển giữa danh sách và bảng, và lọc theo dự án, trạng thái, mức ưu tiên, nhãn, người phụ trách hoặc mức sẵn sàng. Ô chi tiết giữ thuộc tính, bình luận, liên kết và hoạt động ở cùng một nơi.

Các trạng thái là Đang mở, Đang xử lý, Đang xem xét và Đã đóng. Đóng ticket sẽ hỏi chọn Hoàn thành hay Đã hủy. Mức ưu tiên chạy từ Khẩn cấp qua Cao, Bình thường đến Thấp. Di chuyển trên bảng chỉ đổi trạng thái, không đổi việc gán; menu trạng thái cung cấp cách thay thế thao tác kéo bằng bàn phím.

Dự án là nhãn nhóm có thể chỉnh sửa, không phải ranh giới hệ thống tệp. Giá trị gợi ý lấy từ bản checkout hoặc thư mục chính của trình thực thi sở hữu. Các tên trùng nhau chủ động nhóm công việc trên nhiều máy tính; hãy dùng nhãn khác nhau khi các kho cùng tên lại không liên quan.

## Bắt đầu cuộc trò chuyện từ ticket {#start-a-chat-from-a-ticket}

**Tạo cuộc trò chuyện mới từ ticket** mở hộp thoại Cuộc trò chuyện mới thông thường kèm prompt có thể sửa. **Tạo và mở cuộc trò chuyện** lưu ticket mới trước rồi mở hộp thoại đó. Hãy chọn trình thực thi, thư mục/worktree, tác nhân, mô hình, quyền và chỉ dẫn mở đầu trước khi bắt đầu.

Mở hoặc bắt đầu cuộc trò chuyện không gán ticket và không đổi trạng thái. Hủy hộp thoại Cuộc trò chuyện mới để ticket nguyên vẹn. Với [Garcon Script](/vi/garcon-script/), trợ lý có thể gọi `tickets.read(ticket_id)` và truyền mã bản sửa đổi nhận được cho `tickets.claim(ticket_id, expected_revision)`. Đọc và ghi có các quy tắc riêng. Nếu mã bản sửa đổi đã thay đổi, hãy đọc lại trước khi quyết định có nhận ticket hay không.

Cấu hình prompt trong **Cài đặt > Máy chủ > Tự động hóa > Prompt trò chuyện từ ticket**. Các biến được hỗ trợ là `{{ticket_id}}`, `{{ticket_title}}`, `{{ticket_project}}` và `{{ticket_description}}`. Chỉ ID là bắt buộc. Mẫu để trống sẽ khôi phục mẫu mặc định; nội dung ticket không được mở rộng đệ quy.

## Quyền sở hữu và phụ thuộc {#ownership-and-dependencies}

Nhận phụ trách sẽ gán ticket cho cuộc trò chuyện yêu cầu và chuyển công việc đang ở trạng thái Đang mở sang Đang xử lý. Bỏ phụ trách sẽ xóa lượt gán đó. Việc nhận phụ trách ghi nhận trách nhiệm; nó không phải khóa loại trừ lẫn nhau chống lại các thay đổi khác.

Dùng liên kết chặn khi một ticket phải hoàn tất trước thì ticket khác mới sẵn sàng. Liên kết liên quan không có hướng; chỉ nhóm theo cha không chặn công việc. Sẵn sàng nghĩa là đang ở trạng thái Đang mở, chưa được gán và không bị chặn. Các ticket chặn bị hủy vẫn được tính là chưa được giải quyết, nên hãy xem lại các phụ thuộc phía sau khi hủy một ticket.

## Bình luận, lịch sử và khôi phục {#comments-history-and-recovery}

Hoạt động ghi lại các thay đổi kèm chủ thể. Gỡ một bình luận vẫn giữ văn bản trước đó của nó trong lịch sử; đây không phải việc che hoặc loại bỏ thông tin nhạy cảm. **Mở nguồn** chuyển tới kết quả lệnh gốc khi có sẵn, hoặc tới cuộc trò chuyện kèm thông báo khi thiếu đúng dòng đó.

Khôi phục bản nháp là bộ nhớ của tab trình duyệt, không phải bản sao lưu. Sau lần lưu không chắc chắn, hãy dùng **Thử lại cùng một yêu cầu** để xác nhận thao tác ban đầu; đừng tạo thay đổi mới một cách mù quáng. Khi xung đột xảy ra, văn bản của bạn vẫn được giữ để đối chiếu với giá trị hiện tại.

Ticket nằm trong `tickets.sqlite` của không gian làm việc trên bộ điều khiển. Hãy sao lưu cơ sở dữ liệu đang chạy bằng API sao lưu của SQLite hoặc `VACUUM INTO`, không phải bằng cách chỉ chép tệp chính trong lúc đang ghi WAL. Xem [hướng dẫn sao lưu](/vi/backups/).
